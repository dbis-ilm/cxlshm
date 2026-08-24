use shm_cxl::allocator_api2::alloc::Allocator;
use shm_cxl::core::Cacheline;
use shm_cxl::core::{
    cxl_read_cacheline_sync, flush_sync, invalidate_sync, range_flush_sync, range_invalidate_sync,
};
use shm_cxl::cxl::CXLSharedState;
use shm_cxl::cxl_write_sync;
use shm_cxl::mutex::CXLMutexImpl;
use shm_cxl::utils::timestamps::CxlMetricTimer;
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

// Stay comfortably below the bitmap allocator's 64-block single-allocation
// limit. Large edge arrays are exposed as one logical array through a shared
// segment table.
const SEGMENT_U64S: usize = 4 * 1024 * 1024;

/// A u64 view over a region of CXL shared memory. Single-element `get`/`set` go
/// through the library's cacheline read/write primitives; bulk access reads and
/// writes locally and uses the library's range flush/invalidate for coherence.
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

    /// Coherent single-element read via the library's cacheline read.
    pub fn get(&self, i: usize) -> u64 {
        let _timer = CxlMetricTimer::load();
        cxl_read_cacheline_sync(self.cl_of(i)).d[i % 8]
    }

    /// Coherent single-element write via the library's cacheline write macro.
    pub fn set(&self, i: usize, v: u64) {
        let _timer = CxlMetricTimer::store();
        cxl_write_sync!((self.cl_of(i), i % 8, v));
    }

    // Read-modify-write a single slot (invalidate -> modify -> flush).
    pub fn set_rmw(&self, i: usize, v: u64) {
        let _timer = CxlMetricTimer::store();
        let cl = self.cl_of(i);
        invalidate_sync(cl);
        self.store_local(i, v);
        flush_sync(cl);
    }

    pub fn atomic(&self, i: usize) -> &AtomicU64 {
        unsafe { AtomicU64::from_ptr(self.base.add(i)) }
    }

    pub fn fill_flush(&self, len: usize, v: u64) {
        let _timer = CxlMetricTimer::store();
        for i in 0..len {
            self.store_local(i, v);
        }
        self.flush_range(len);
    }

    pub fn store_slice_flush(&self, data: &[u64]) {
        let _timer = CxlMetricTimer::store();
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

    #[inline]
    pub fn load_f64_local(&self, i: usize) -> f64 {
        f64::from_bits(self.load_local(i))
    }

    #[inline]
    pub fn store_f64_local(&self, i: usize, x: f64) {
        self.store_local(i, x.to_bits());
    }
}

pub struct ShmSegmentedU64Array {
    segments: Vec<ShmU64Array>,
    len: usize,
    segment_len: usize,
}

unsafe impl Send for ShmSegmentedU64Array {}
unsafe impl Sync for ShmSegmentedU64Array {}

impl ShmSegmentedU64Array {
    /// Allocate an uninitialized segmented logical array and publish its
    /// segment table. Callers initialize/flush only the ranges they use.
    pub fn create_uninit<A: Allocator>(alloc: &A, len: usize) -> (Self, u64) {
        let segment_count = len.max(1).div_ceil(SEGMENT_U64S);
        let table = ShmU64Array::from_cl(alloc_u64_region(alloc, 3 + segment_count));
        let mut segments = Vec::with_capacity(segment_count);
        for segment_index in 0..segment_count {
            let begin = segment_index * SEGMENT_U64S;
            let segment_len = (len.saturating_sub(begin)).min(SEGMENT_U64S).max(1);
            let segment = ShmU64Array::from_cl(alloc_u64_region(alloc, segment_len));
            table.store_local(3 + segment_index, segment.offset());
            segments.push(segment);
        }
        table.store_local(0, len as u64);
        table.store_local(1, SEGMENT_U64S as u64);
        table.store_local(2, segment_count as u64);
        table.flush_range(3 + segment_count);
        let table_offset = table.offset();
        (
            Self {
                segments,
                len,
                segment_len: SEGMENT_U64S,
            },
            table_offset,
        )
    }

    /// Allocate and populate a segmented logical array. The returned offset
    /// points to a CXL-resident table used by attaching peers.
    pub fn create<A: Allocator>(alloc: &A, values: &[u64]) -> (Self, u64) {
        let segment_count = values.len().max(1).div_ceil(SEGMENT_U64S);
        let table = ShmU64Array::from_cl(alloc_u64_region(alloc, 3 + segment_count));
        let mut segments = Vec::with_capacity(segment_count);
        for segment_index in 0..segment_count {
            let begin = segment_index * SEGMENT_U64S;
            let end = (begin + SEGMENT_U64S).min(values.len());
            let segment = ShmU64Array::from_cl(alloc_u64_region(alloc, (end - begin).max(1)));
            if begin < end {
                segment.store_slice_flush(&values[begin..end]);
            }
            table.store_local(3 + segment_index, segment.offset());
            segments.push(segment);
        }
        table.store_local(0, values.len() as u64);
        table.store_local(1, SEGMENT_U64S as u64);
        table.store_local(2, segment_count as u64);
        table.flush_range(3 + segment_count);
        let table_offset = table.offset();
        (
            Self {
                segments,
                len: values.len(),
                segment_len: SEGMENT_U64S,
            },
            table_offset,
        )
    }

    pub fn attach(table_offset: u64) -> Self {
        let table = ShmU64Array::from_offset(table_offset);
        table.invalidate_range(3);
        let len = table.load_local(0) as usize;
        let segment_len = table.load_local(1) as usize;
        let segment_count = table.load_local(2) as usize;
        table.invalidate_range(3 + segment_count);
        let segments = (0..segment_count)
            .map(|index| ShmU64Array::from_offset(table.load_local(3 + index)))
            .collect();
        Self {
            segments,
            len,
            segment_len,
        }
    }

    #[inline]
    pub fn load_local(&self, index: usize) -> u64 {
        debug_assert!(index < self.len);
        self.segments[index / self.segment_len].load_local(index % self.segment_len)
    }

    #[inline]
    pub fn store_local(&self, index: usize, value: u64) {
        debug_assert!(index < self.len);
        self.segments[index / self.segment_len].store_local(index % self.segment_len, value);
    }

    fn for_each_slice(
        &self,
        start: usize,
        len: usize,
        mut apply: impl FnMut(&ShmU64Array, usize, usize),
    ) {
        let mut logical = start;
        let end = start.saturating_add(len).min(self.len);
        while logical < end {
            let segment_index = logical / self.segment_len;
            let offset = logical % self.segment_len;
            let width = (end - logical).min(self.segment_len - offset);
            apply(&self.segments[segment_index], offset, width);
            logical += width;
        }
    }

    pub fn flush_slice(&self, start: usize, len: usize) {
        self.for_each_slice(start, len, |segment, offset, width| {
            segment.flush_slice(offset, width)
        });
    }

    pub fn invalidate_slice(&self, start: usize, len: usize) {
        self.for_each_slice(start, len, |segment, offset, width| {
            segment.invalidate_slice(offset, width)
        });
    }

    pub fn invalidate_all(&self) {
        for (index, segment) in self.segments.iter().enumerate() {
            let begin = index * self.segment_len;
            let len = (self.len - begin).min(self.segment_len);
            segment.invalidate_range(len.max(1));
        }
    }
}

/// A host-shared lock: the library's inter-host CXL mutex, plus a local mutex so
/// multiple threads on the same host serialize before contending for it.
pub struct HostSharedLock {
    shared: CXLMutexImpl,
    local: Mutex<()>,
}

impl HostSharedLock {
    /// Cachelines needed for the shared lock state (as required by the library
    /// mutex for `nhosts` participants).
    pub fn required_cachelines(nhosts: usize) -> usize {
        <CXLMutexImpl as CXLSharedState>::required_cxl_shared_state_cachelines_n(nhosts)
    }

    pub fn init_shared(base: *mut Cacheline, nhosts: usize) -> Self {
        HostSharedLock {
            shared: CXLMutexImpl::init(base, nhosts),
            local: Mutex::new(()),
        }
    }

    pub fn attach(base: *mut Cacheline, _nhosts: usize) -> Self {
        HostSharedLock {
            shared: CXLMutexImpl::from_cl_sync(base).unwrap(),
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
    for k in 0..len {
        let nb = unsafe { *nbrs.add(k) };
        if unsafe { *dist_ptr.add(nb as usize) } == UNVISITED {
            out.push(nb);
        }
    }
}

pub fn gather_sum_f64(vals: *const f64, nbrs: *const u64, len: usize) -> f64 {
    let mut s = 0.0f64;
    for k in 0..len {
        s += unsafe { *vals.add(*nbrs.add(k) as usize) };
    }
    s
}
