use shm_cxl::allocator_api2::alloc::Allocator;
use shm_cxl::core::{Cacheline, range_flush_sync, range_invalidate_sync};
use std::alloc::Layout;

pub fn alloc_cachelines<A: Allocator>(alloc: &A, cls: usize) -> *mut Cacheline {
    let mem = alloc
        .allocate(Layout::from_size_align(cls.max(1) * 64, 64).unwrap())
        .unwrap();
    mem.as_ptr() as *mut Cacheline
}

pub fn alloc_u64_region<A: Allocator>(alloc: &A, len_u64: usize) -> *mut Cacheline {
    alloc_cachelines(alloc, len_u64.div_ceil(8).max(1))
}

/// A u64 view over a CXL region. Callers divide writes into cacheline-aligned,
/// host-owned ranges and explicitly flush/invalidate at synchronization points.
pub struct ShmU64Array {
    base: *mut u64,
}

unsafe impl Send for ShmU64Array {}
unsafe impl Sync for ShmU64Array {}

impl ShmU64Array {
    pub fn from_cl(base_cl: *mut Cacheline) -> Self {
        ShmU64Array {
            base: base_cl as *mut u64,
        }
    }

    pub fn from_offset(offset: u64) -> Self {
        ShmU64Array::from_cl(Cacheline::ptr_from_offset(offset))
    }

    pub fn offset(&self) -> u64 {
        Cacheline::ptr_to_offset(self.base as *mut Cacheline)
    }

    #[inline]
    pub fn load_local(&self, i: usize) -> u64 {
        unsafe { *self.base.add(i) }
    }

    #[inline]
    pub fn store_local(&self, i: usize, v: u64) {
        unsafe { *self.base.add(i) = v }
    }

    pub fn invalidate_range(&self, len: usize) {
        range_invalidate_sync(self.base as *const Cacheline, len.div_ceil(8));
    }

    #[inline]
    fn cacheline_span(start: usize, len: usize) -> (usize, usize) {
        if len == 0 {
            return (0, 0);
        }
        let first = start / 8;
        let last = (start + len - 1) / 8;
        (first, last - first + 1)
    }

    /// Flush only the cachelines covering `[start, start+len)`.
    pub fn flush_slice(&self, start: usize, len: usize) {
        let (first, cls) = Self::cacheline_span(start, len);
        if cls == 0 {
            return;
        }
        range_flush_sync(unsafe { (self.base as *const Cacheline).add(first) }, cls);
    }

    /// Invalidate only the cachelines covering `[start, start+len)`.
    pub fn invalidate_slice(&self, start: usize, len: usize) {
        let (first, cls) = Self::cacheline_span(start, len);
        if cls == 0 {
            return;
        }
        range_invalidate_sync(unsafe { (self.base as *const Cacheline).add(first) }, cls);
    }
}
