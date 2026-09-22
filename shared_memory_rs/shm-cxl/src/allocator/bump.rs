use crate::cxl::CXLSharedState;
use crate::core::Cacheline;

/// A really simple bump alloc.
/// Base address.
/// Global lock.
/// Reset function that marks all allocations as freed.
#[derive(Debug)]
pub struct CXLBumpAlloc {
    pub base_cl: *mut Cacheline,

    pub size: usize,
}

impl CXLBumpAlloc {

}

impl CXLSharedState for CXLBumpAlloc {
    fn required_cxl_shared_state_cachelines_static() -> usize {
        unimplemented!()
    }
    fn required_cxl_shared_state_cachelines_n(_n: usize) -> usize {
        unimplemented!()
    }
    fn required_cxl_shared_state_cachelines(&self) -> usize {
        self.size
    }
    fn get_cxl_type_id() -> u64 {
        0xABCD_9876
    }
}
