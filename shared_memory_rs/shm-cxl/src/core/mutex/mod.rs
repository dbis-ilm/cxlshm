pub mod two_host;
pub mod n_host;
pub mod common;
pub mod opts;

///
pub type CXLMutexImpl = n_host::TournamentPetersonLock;

pub use common::CXLMutexGuarded;
pub use common::CXLMutexGuard;
pub use common::CXLMutex;
