use crate::core::Cacheline;

pub const CXL_ALLOC_MIN_SIZE: usize = 16 << 20;

pub trait CXLAlloc {
    fn get_base(&self) -> *mut Cacheline;
}
