//! Mutex implementations tailored for CXL shared memory.
//! Relies on the primitives in the core module.

/// Options for creating a lock
pub mod opts;

pub mod common;
/// Convenience
pub use common::CXLMutex;
pub use common::CXLMutexGuard;
pub use common::CXLMutexGuarded;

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
