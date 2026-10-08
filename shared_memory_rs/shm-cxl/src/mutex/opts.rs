use crate::core::host::MAX_HOSTS;
use crate::cxl::CXLSharedState;
use crate::cxl_v2::CXLSizedObject;
use crate::mutex::n_host::{BakeryLock, TournamentPetersonLock};
use crate::mutex::opts::{CXLMutexVariant::Bakery, CXLMutexVariant::TournamentPeterson};

// ------------------------------------------------------
// MutexOptions
// ------------------------------------------------------

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub enum CXLMutexVariant {
    TournamentPeterson,
    Bakery,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct MutexOptions {
    // How many hosts should be considered when creating the lock
    hosts: usize,
    // Which variant to use
    variant: CXLMutexVariant,
}
impl MutexOptions {
    pub fn default() -> Self {
        MutexOptions {
            hosts: MAX_HOSTS,
            variant: CXLMutexVariant::Bakery,
        }
    }
    pub fn variant(variant: CXLMutexVariant) -> Self {
        MutexOptions {
            hosts: MAX_HOSTS,
            variant,
        }
    }
}

impl CXLSizedObject for MutexOptions {
    fn required_cachelines(&self) -> usize {
        match self.variant {
            TournamentPeterson => {
                TournamentPetersonLock::required_cxl_shared_state_cachelines_n(self.hosts)
            }
            Bakery => BakeryLock::required_cxl_shared_state_cachelines_n(self.hosts),
        }
    }
}
