//! Mutex implementations tailored for CXL shared memory.
//! Relies on the primitives in the core module.

/// Peterson mutex implementation.
/// Can only be used with two hosts but should be the fastest mutex possible in that scenario.
pub mod two_host;

/// Implementations of a Bakery and a Tournament Peterson mutex.
/// Therefore applicable to situations where more than 2 hosts need a shared mutex.
pub mod n_host;
use n_host::{BakeryLock, TournamentPetersonLock};

use crate::core::Cacheline;

/// A crude way to switch which implementation we are currently using
pub type CXLMutexImpl = n_host::BakeryLock;

/// The C API for this crate
mod c_api;

// ------------------------------------------------------
// Mutex API
// ------------------------------------------------------

pub trait CXLMutex {
    fn lock(&self);
    fn unlock(&self);
}

/// Allows creating a guard object that locks on creation
/// and unlocks on destroy.
pub struct CXLMutexGuard<'a, L: CXLMutex> {
    lock: &'a L,
}
impl<'a, L: CXLMutex> CXLMutexGuard<'a, L> {
    pub fn new(lock: &'a L) -> Self {
        lock.lock();
        CXLMutexGuard { lock }
    }
}
impl<'a, L: CXLMutex> Drop for CXLMutexGuard<'a, L> {
    fn drop(&mut self) {
        self.lock.unlock();
    }
}

/// A convenience Feature
pub trait CXLMutexGuarded: CXLMutex + Sized {
    #[must_use = "Not using the return value drops the lock immediatly!"]
    fn lock_guard(&self) -> CXLMutexGuard<'_, Self> {
        CXLMutexGuard::new(self)
    }
}
impl<L: CXLMutex> CXLMutexGuarded for L {}

// ------------------------------------------------------
// Mutex creation options
// ------------------------------------------------------

#[repr(C)]
#[derive(PartialEq, Eq, Debug, Clone, Copy)]
pub enum CXLMutexVariant {
    Bakery,
    TournamentPeterson,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct MutexOptions {
    mutex: CXLMutexVariant,
}
impl MutexOptions {
    /// Default is Bakery
    pub fn default() -> Self {
        MutexOptions {
            mutex: CXLMutexVariant::Bakery,
        }
    }
    pub fn with_mutex(mut self, mutex: CXLMutexVariant) -> Self {
        self.mutex = mutex;
        self
    }
}

// ------------------------------------------------------
// Mutex creation
// ------------------------------------------------------

use crate::cxl::{cxl_new_sized_obj, cxl_typed_from_cl_sync, cxl_typed_get_size_cl};
use crate::cxl_v2::{CXLSizedObject, Ctx};

#[derive(Debug)]
enum CXLLockImpl {
    CXLBakery(BakeryLock),
    CXLTournamentPeterson(TournamentPetersonLock),
}

#[repr(C)]
#[derive(Debug)]
pub struct CXLLockObject {
    base_cl: *mut Cacheline,

    lock_impl: CXLLockImpl,
}

impl CXLLockObject {
    #[inline]
    pub fn lock_cl(&self) -> *mut Cacheline {
        unsafe { self.base_cl.add(1) }
    }

    pub fn init(base_cl: *mut Cacheline, ctx: Ctx) -> Self {
        let header_cl = base_cl;
        let lock_cl = unsafe { header_cl.add(1) };

        let lock_impl: CXLLockImpl = match ctx.config.mutex.mutex {
            CXLMutexVariant::Bakery => {
                CXLLockImpl::CXLBakery(BakeryLock::init(lock_cl, ctx.clone()))
            }
            CXLMutexVariant::TournamentPeterson => CXLLockImpl::CXLTournamentPeterson(
                TournamentPetersonLock::init(lock_cl, ctx.clone()),
            ),
        };

        cxl_new_sized_obj::<CXLLockObject>(base_cl, 1 + lock_impl.required_cachelines() as u64);

        CXLLockObject { base_cl, lock_impl }
    }

    pub fn from_cl_sync(base_cl: *mut Cacheline, ctx: Ctx) -> Option<Self> {
        cxl_typed_from_cl_sync(base_cl, |_m| {
            let header_cl = base_cl;
            let lock_cl = unsafe { header_cl.add(1) };

            let lock_impl: CXLLockImpl = match ctx.config.mutex.mutex {
                CXLMutexVariant::Bakery => {
                    CXLLockImpl::CXLBakery(BakeryLock::from_cl_sync(lock_cl, ctx.clone()).unwrap())
                }
                CXLMutexVariant::TournamentPeterson => CXLLockImpl::CXLTournamentPeterson(
                    TournamentPetersonLock::from_cl_sync(lock_cl, ctx.clone()).unwrap(),
                ),
            };

            CXLLockObject { base_cl, lock_impl }
        })
    }
}

impl CXLMutex for CXLLockObject {
    fn lock(&self) {
        match &self.lock_impl {
            CXLLockImpl::CXLBakery(l) => l.lock(),
            CXLLockImpl::CXLTournamentPeterson(l) => {
                l.lock();
            }
        }
    }
    fn unlock(&self) {
        match &self.lock_impl {
            CXLLockImpl::CXLBakery(l) => l.unlock(),
            CXLLockImpl::CXLTournamentPeterson(l) => {
                l.unlock();
            }
        }
    }
}

impl crate::cxl::CXLSharedState for CXLLockObject {
    fn required_cxl_shared_state_cachelines_static() -> usize {
        unimplemented!()
    }
    fn required_cxl_shared_state_cachelines_n(_n: usize) -> usize {
        unimplemented!()
    }
    fn required_cxl_shared_state_cachelines(&self) -> usize {
        cxl_typed_get_size_cl::<CXLLockObject>(self.base_cl) as usize
    }
    fn get_cxl_type_id() -> u64 {
        0x1337A
    }
}

impl crate::cxl_v2::CXLSizedObject for CXLLockObject {
    fn required_cachelines(&self) -> usize {
        cxl_typed_get_size_cl::<CXLLockObject>(self.base_cl) as usize
    }
}
