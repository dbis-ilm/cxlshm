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

impl crate::cxl_obj::CXLConfigurationObject for MutexOptions {
    fn required_cachelines(ctx: &Ctx) -> usize {
        // Header + lock impl
        1 + match ctx.config.mutex.mutex {
            Bakery => BakeryLock::required_cachelines(ctx),
            TournamentPeterson => TournamentPetersonLock::required_cachelines(ctx),
        }
    }
}

// ------------------------------------------------------
// Mutex creation
// ------------------------------------------------------

use crate::cxl::Ctx;
use crate::cxl_obj::{CXLConfigurationObject, cxl_sized_obj_from_cl_sync, cxl_sized_obj_new};
use crate::mutex::CXLMutexVariant::{Bakery, TournamentPeterson};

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
    const MAGIC: u64 = 0x1337A;

    #[inline]
    pub fn lock_cl(&self) -> *mut Cacheline {
        unsafe { self.base_cl.add(1) }
    }

    pub fn init(base_cl: *mut Cacheline, ctx: Ctx) -> Self {
        let lock_cl = cxl_sized_obj_new::<CXLLockObject>(
            base_cl,
            MutexOptions::required_cachelines(&ctx) as u64,
        );

        let lock_impl: CXLLockImpl = match ctx.config.mutex.mutex {
            CXLMutexVariant::Bakery => {
                CXLLockImpl::CXLBakery(BakeryLock::init(lock_cl, ctx.clone()))
            }
            CXLMutexVariant::TournamentPeterson => CXLLockImpl::CXLTournamentPeterson(
                TournamentPetersonLock::init(lock_cl, ctx.clone()),
            ),
        };

        CXLLockObject { base_cl, lock_impl }
    }

    pub fn from_cl_sync(base_cl: *mut Cacheline, ctx: Ctx) -> Option<Self> {
        cxl_sized_obj_from_cl_sync(base_cl, |_m, lock_cl| {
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

impl crate::cxl_obj::CXLObject for CXLLockObject {
    fn obj_type_id() -> u64 {
        CXLLockObject::MAGIC
    }
    fn base_cl(&self) -> *mut Cacheline {
        self.base_cl
    }
}
