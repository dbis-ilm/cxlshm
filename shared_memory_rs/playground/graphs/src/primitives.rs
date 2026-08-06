use shm_cxl::allocator_api2::alloc::Allocator;
use shm_cxl::core::Cacheline;
use shm_cxl::core::host::get_machine_id;
use shm_cxl::core::{
    cxl_read_cacheline_sync, cxl_write_cl_sync, flush_sync, invalidate_sync, range_flush_sync,
    range_invalidate_sync,
};
use std::alloc::Layout;
use std::sync::Mutex;
use std::sync::atomic::AtomicU64;

pub const UNVISITED: u64 = u64::MAX;

pub fn alloc_cachelines<A: Allocator>(alloc: &A, cls: usize) -> *mut Cacheline {
    let mem = alloc
        .allocate(Layout::from_size_align(cls.max(1) * 64, 64).unwrap())
        .unwrap();
    mem.as_ptr() as *mut Cacheline
}

pub fn alloc_u64_region<A: Allocator>(alloc: &A, len_u64: usize) -> *mut Cacheline {
    alloc_cachelines(alloc, len_u64.div_ceil(8).max(1))
}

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

    pub fn as_ptr(&self) -> *const u64 {
        self.base
    }

    #[inline]
    fn cl_of(&self, i: usize) -> *mut Cacheline {
        Cacheline::to_containing_cl(unsafe { self.base.add(i) } as *mut u8)
    }

    #[inline]
    pub fn load_local(&self, i: usize) -> u64 {
        unsafe { *self.base.add(i) }
    }

    #[inline]
    pub fn store_local(&self, i: usize, v: u64) {
        unsafe { *self.base.add(i) = v }
    }

    pub fn get(&self, i: usize) -> u64 {
        invalidate_sync(self.cl_of(i));
        self.load_local(i)
    }

    pub fn set(&self, i: usize, v: u64) {
        self.store_local(i, v);
        flush_sync(self.cl_of(i));
    }

    pub fn atomic(&self, i: usize) -> &AtomicU64 {
        unsafe { AtomicU64::from_ptr(self.base.add(i)) }
    }

    pub fn fill_flush(&self, len: usize, v: u64) {
        for i in 0..len {
            self.store_local(i, v);
        }
        self.flush_range(len);
    }

    pub fn store_slice_flush(&self, data: &[u64]) {
        for (i, v) in data.iter().enumerate() {
            self.store_local(i, *v);
        }
        self.flush_range(data.len());
    }

    pub fn flush_range(&self, len: usize) {
        range_flush_sync(self.base as *const Cacheline, len.div_ceil(8));
    }

    pub fn invalidate_range(&self, len: usize) {
        range_invalidate_sync(self.base as *const Cacheline, len.div_ceil(8));
    }
}

pub struct CxlBakeryLock {
    base: *mut Cacheline,
    nhosts: usize,
}

unsafe impl Send for CxlBakeryLock {}
unsafe impl Sync for CxlBakeryLock {}

impl CxlBakeryLock {
    pub fn required_cachelines(nhosts: usize) -> usize {
        2 * nhosts
    }

    pub fn init_shared(base: *mut Cacheline, nhosts: usize) -> Self {
        for i in 0..(2 * nhosts) {
            cxl_write_cl_sync(unsafe { base.add(i) }, &Cacheline::from_b0(0));
        }
        CxlBakeryLock { base, nhosts }
    }

    pub fn attach(base: *mut Cacheline, nhosts: usize) -> Self {
        CxlBakeryLock { base, nhosts }
    }

    #[inline]
    fn entering(&self, i: usize) -> *mut Cacheline {
        unsafe { self.base.add(i) }
    }

    #[inline]
    fn number(&self, i: usize) -> *mut Cacheline {
        unsafe { self.base.add(self.nhosts + i) }
    }

    #[inline]
    fn myid(&self) -> usize {
        (get_machine_id() - 1) as usize
    }

    pub fn lock(&self) {
        let me = self.myid();

        cxl_write_cl_sync(self.entering(me), &Cacheline::from_b0(1));

        let mut max = 0u64;
        for i in 0..self.nhosts {
            let n = cxl_read_cacheline_sync(self.number(i)).d[0];
            if n > max {
                max = n;
            }
        }
        let my_num = max + 1;
        cxl_write_cl_sync(self.number(me), &Cacheline::from_b0(my_num));
        cxl_write_cl_sync(self.entering(me), &Cacheline::from_b0(0));

        for i in 0..self.nhosts {
            if i == me {
                continue;
            }
            while cxl_read_cacheline_sync(self.entering(i)).d[0] != 0 {
                core::hint::spin_loop();
            }
            loop {
                let num = cxl_read_cacheline_sync(self.number(i)).d[0];
                if num == 0 || (my_num, me) < (num, i) {
                    break;
                }
                core::hint::spin_loop();
            }
        }
    }

    pub fn unlock(&self) {
        let me = self.myid();
        cxl_write_cl_sync(self.number(me), &Cacheline::from_b0(0));
    }
}

pub struct HostSharedLock {
    shared: CxlBakeryLock,
    local: Mutex<()>,
}

unsafe impl Send for HostSharedLock {}
unsafe impl Sync for HostSharedLock {}

impl HostSharedLock {
    pub fn init_shared(base: *mut Cacheline, nhosts: usize) -> Self {
        HostSharedLock {
            shared: CxlBakeryLock::init_shared(base, nhosts),
            local: Mutex::new(()),
        }
    }

    pub fn attach(base: *mut Cacheline, nhosts: usize) -> Self {
        HostSharedLock {
            shared: CxlBakeryLock::attach(base, nhosts),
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

pub fn filter_unvisited(dist_ptr: *const u64, nbrs: *const u64, len: usize, out: &mut Vec<u64>) {
    #[cfg(target_arch = "x86_64")]
    {
        if is_x86_feature_detected!("avx2") {
            unsafe { filter_unvisited_avx2(dist_ptr, nbrs, len, out) };
            return;
        }
    }
    filter_unvisited_scalar(dist_ptr, nbrs, len, out);
}

pub fn filter_unvisited_scalar(
    dist_ptr: *const u64,
    nbrs: *const u64,
    len: usize,
    out: &mut Vec<u64>,
) {
    for k in 0..len {
        let nb = unsafe { *nbrs.add(k) };
        if unsafe { *dist_ptr.add(nb as usize) } == UNVISITED {
            out.push(nb);
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn filter_unvisited_avx2(
    dist_ptr: *const u64,
    nbrs: *const u64,
    len: usize,
    out: &mut Vec<u64>,
) {
    use std::arch::x86_64::*;

    unsafe {
        let unvisited = _mm256_set1_epi64x(-1);
        let mut k = 0usize;
        while k + 4 <= len {
            let idx = _mm256_loadu_si256(nbrs.add(k) as *const __m256i);
            let gathered = _mm256_i64gather_epi64::<8>(dist_ptr as *const i64, idx);
            let eq = _mm256_cmpeq_epi64(gathered, unvisited);
            let mask = _mm256_movemask_pd(_mm256_castsi256_pd(eq));
            if mask != 0 {
                for lane in 0..4 {
                    if (mask & (1 << lane)) != 0 {
                        out.push(*nbrs.add(k + lane));
                    }
                }
            }
            k += 4;
        }
        while k < len {
            let nb = *nbrs.add(k);
            if *dist_ptr.add(nb as usize) == UNVISITED {
                out.push(nb);
            }
            k += 1;
        }
    }
}
