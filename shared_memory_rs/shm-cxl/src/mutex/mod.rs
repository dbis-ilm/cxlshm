//! Mutex implementations tailored for CXL shared memory.
//! Relies on the primitives in the core module.

/// Peterson mutex implementation.
/// Can only be used with two hosts but should be the fastest mutex possible in that scenario.
pub mod two_host;

/// Implementations of a Bakery and a Tournament Peterson mutex.
/// Therefore applicable to situations where more than 2 hosts need a shared mutex.
pub mod n_host;
use n_host::{BakeryLock, TournamentPetersonLock};

/// A wrapper to allow for local lock contention.
pub mod host_shared;
pub use host_shared::{HostSharedGuard, HostSharedLock};

use crate::core::Cacheline;

/// A crude way to switch which implementation we are currently using
pub type CXLMutexImpl = n_host::BakeryLock;

/// The C API for this crate
mod c_api;

// ------------------------------------------------------
// Mutex API
// ------------------------------------------------------

pub trait GenericLock {
    fn lock(&self);
    fn unlock(&self);
}

/// Allows creating a guard object that locks on creation
/// and unlocks on destroy.
pub struct CXLMutexGuard<'a, L: GenericLock> {
    lock: &'a L,
}
impl<'a, L: GenericLock> CXLMutexGuard<'a, L> {
    pub fn new(lock: &'a L) -> Self {
        lock.lock();
        CXLMutexGuard { lock }
    }
}
impl<'a, L: GenericLock> Drop for CXLMutexGuard<'a, L> {
    fn drop(&mut self) {
        self.lock.unlock();
    }
}

/// A convenience Feature
pub trait CXLMutexGuarded: GenericLock + Sized {
    #[must_use = "Not using the return value drops the lock immediatly!"]
    fn lock_guard(&self) -> CXLMutexGuard<'_, Self> {
        CXLMutexGuard::new(self)
    }
}
impl<L: GenericLock> CXLMutexGuarded for L {}

// ------------------------------------------------------
// Default Mutex creation options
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
    /// Default is bakery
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

impl crate::cxl_v2::CXLSizedObject for MutexOptions {
    fn required_cachelines(&self) -> usize {
        match self.mutex {
            CXLMutexVariant::Bakery => {
                0
                //BakeryLock::required_cxl_shared_state_cachelines_n(self.hosts)
            }
            CXLMutexVariant::TournamentPeterson => {
                0
                //TournamentPetersonLock::required_cxl_shared_state_cachelines_n(self.hosts)
            }
        }
    }
}

// ------------------------------------------------------
// The Mutex API
// ------------------------------------------------------

use crate::cxl::{CXLSharedState, cxl_new_sized_obj, cxl_typed_from_cl_sync, cxl_typed_get_size_cl};
use crate::cxl_v2::{CXLSizedObject, Ctx};

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct CXLLock {
    base_cl: *mut Cacheline,

    pub variant: CXLMutexVariant,

    // TODO box the struct of the lock somehow and ppu the box here
}

impl CXLLock {

    #[inline]
    pub fn lock_cl(&self) -> *mut Cacheline {
        unsafe { self.base_cl.add(1) }
    }

    pub fn init(base_cl: *mut Cacheline, ctx: Ctx) -> Self {
        let header_cl = base_cl;
        let lock_cl = unsafe { header_cl.add(1) };

        // TODO make this selectable
        let l = BakeryLock::init(lock_cl, ctx.num_hosts());

        cxl_new_sized_obj::<CXLLock>(base_cl, 1 + l.required_cachelines() as u64);

        CXLLock {
            base_cl,
            variant: CXLMutexVariant::Bakery,
        }
    }

    pub fn from_cl_sync(base_cl: *mut Cacheline, _ctx: Ctx) -> Option<Self> {
        cxl_typed_from_cl_sync(base_cl, |_m| CXLLock {
            base_cl,
            variant: CXLMutexVariant::Bakery,
        })
    }
}

impl GenericLock for CXLLock {
    fn lock(&self) {
        match self.variant {
            CXLMutexVariant::Bakery => {

            }
            CXLMutexVariant::TournamentPeterson => {

            }
        }
    }
    fn unlock(&self) {
        match self.variant {
            CXLMutexVariant::Bakery => {

            }
            CXLMutexVariant::TournamentPeterson => {

            }
        }
    }
}

impl crate::cxl::CXLSharedState for CXLLock {
    fn required_cxl_shared_state_cachelines_static() -> usize {
        unimplemented!()
    }
    fn required_cxl_shared_state_cachelines_n(_n: usize) -> usize {
        unimplemented!()
    }
    fn required_cxl_shared_state_cachelines(&self) -> usize {
        cxl_typed_get_size_cl::<CXLLock>(self.base_cl) as usize
    }
    fn get_cxl_type_id() -> u64 {
        0x1337A
    }
}

impl crate::cxl_v2::CXLSizedObject for CXLLock {
    fn required_cachelines(&self) -> usize {
        cxl_typed_get_size_cl::<CXLLock>(self.base_cl) as usize
    }
}
