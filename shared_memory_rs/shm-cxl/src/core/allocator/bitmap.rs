use crate::core::mutex::CXLMutexImpl;
use crate::core::{Cacheline, cl_set_zero_sync, cxl_read_cacheline_sync, cxl_write_cl_sync};
use crate::cxl::CXLSharedState;
use crate::cxl_write_sync;
use allocator_api2::alloc::Allocator;
use llfree::TreesLock;
use log::trace;

use std::ptr::NonNull;

/// A CXL global Block allocator
/// Bitmap of free blocks.
/// Small improvment: keep track of local free blocks and use that to serve the next request.
#[derive(Debug)]
pub struct CXLBitMapAlloc {
    // Local constants
    // ---------------
    // Params
    pub block_size: usize,
    pub memory_size: usize,

    // Number of cachelines used by the bitmap itself
    bit_map_cls: usize,
    // Number of blocks that actually fit in the free-memory region. Allocations
    // are only served from bits [0, max_blocks); the tail bits of the last
    // bitmap cacheline are unused.
    max_blocks: usize,

    // Remote state
    // ------------
    lock: CXLMutexImpl,

    //
    bit_map_start: *mut Cacheline,

    //
    free_memory_start: *mut Cacheline,
}

//TODO maybe implement copy trait?

impl CXLBitMapAlloc {
    ///
    pub fn try_new(
        addr: *mut Cacheline,
        block_size: usize,
        memory_size: usize,
        hosts: usize,
    ) -> Result<Self, allocator_api2::alloc::AllocError> {
        let mut next_cl = unsafe { addr.add(1) };
        // Locks
        let lock = CXLMutexImpl::init(next_cl, hosts);
        let bit_map_start_cl = unsafe { next_cl.add(lock.required_cxl_shared_state_cachelines()) };

        // Space left for the bitmap + the data it tracks, after the meta
        // cacheline and the lock state.
        let overhead_bytes = (bit_map_start_cl as usize) - (addr as usize);
        if memory_size <= overhead_bytes {
            return Err(allocator_api2::alloc::AllocError);
        }
        let usable = memory_size - overhead_bytes;

        // The bitmap steals a (tiny, relative to block_size) slice of `usable`;
        // one bit tracks one block. Size the bitmap for the whole region then
        // clamp the number of actually-usable blocks to what is left after it.
        let bit_map_cls = (usable / block_size).div_ceil(512).max(1);
        let bitmap_bytes = bit_map_cls * 64;
        if usable <= bitmap_bytes {
            return Err(allocator_api2::alloc::AllocError);
        }
        let max_blocks = (usable - bitmap_bytes) / block_size;
        if max_blocks == 0 {
            return Err(allocator_api2::alloc::AllocError);
        }

        // Meta: persisted so peers attaching via `from_cl` derive the identical
        // layout instead of recomputing (and possibly disagreeing).
        cxl_write_sync!( (addr=>[
            (0, block_size), (1, memory_size), (2, hosts),
            (3, bit_map_cls), (4, max_blocks)
        ]) );

        // Clear the bitmap
        for i in 0..bit_map_cls {
            cl_set_zero_sync(unsafe { bit_map_start_cl.add(i) });
        }
        next_cl = unsafe { bit_map_start_cl.add(bit_map_cls) };

        Ok(CXLBitMapAlloc {
            block_size,
            memory_size,
            bit_map_cls,
            max_blocks,
            lock,
            bit_map_start: bit_map_start_cl,
            free_memory_start: next_cl,
        })
    }

    pub fn from_cl(base: *mut Cacheline) -> Self {
        let meta = cxl_read_cacheline_sync(base);
        let block_size = meta.d[0] as usize;
        let memory_size = meta.d[1] as usize;
        let bit_map_cls = meta.d[3] as usize;
        let max_blocks = meta.d[4] as usize;

        let next_cl = unsafe { base.add(1) };
        let lock = CXLMutexImpl::from_cl_sync(next_cl).unwrap();
        let bit_map_start = unsafe { next_cl.add(lock.required_cxl_shared_state_cachelines()) };
        let free_memory_start = unsafe { bit_map_start.add(bit_map_cls) };
        CXLBitMapAlloc {
            block_size,
            memory_size,
            bit_map_cls,
            max_blocks,
            lock,
            bit_map_start,
            free_memory_start,
        }
    }

    /// Scans the bitmap for the first run of `need` consecutive free blocks and
    /// returns its global start bit index. Runs may span u64 words and
    /// cachelines. Each bitmap cacheline is read from CXL exactly once.
    fn find_run(&self, need: usize) -> Option<usize> {
        let mut run = 0usize;
        let mut start = 0usize;
        let mut cur_cl = usize::MAX;
        let mut cl = Cacheline::empty();
        for bit in 0..self.max_blocks {
            let cl_idx = bit / 512;
            if cl_idx != cur_cl {
                cl = cxl_read_cacheline_sync(unsafe { self.bit_map_start.add(cl_idx) });
                cur_cl = cl_idx;
            }
            let word = (bit % 512) / 64;
            let b = bit % 64;
            let free = (cl.d[word] >> b) & 1 == 0;
            if free {
                if run == 0 {
                    start = bit;
                }
                run += 1;
                if run == need {
                    return Some(start);
                }
            } else {
                run = 0;
            }
        }
        None
    }

    /// Sets (or clears) the `len` bits starting at global bit index `start`.
    /// Handles spans crossing u64-word and cacheline boundaries, doing one
    /// read-modify-write per affected cacheline.
    fn set_span(&self, start: usize, len: usize, value: bool) {
        let end = start + len;
        let mut bit = start;
        while bit < end {
            let cl_idx = bit / 512;
            let cl_addr = unsafe { self.bit_map_start.add(cl_idx) };
            let mut cl = cxl_read_cacheline_sync(cl_addr);
            let cl_end = end.min((cl_idx + 1) * 512);
            while bit < cl_end {
                let word = (bit % 512) / 64;
                let b = bit % 64;
                let word_end = cl_end.min((bit / 64 + 1) * 64);
                let cnt = word_end - bit;
                let mask = if cnt >= 64 {
                    u64::MAX
                } else {
                    ((1u64 << cnt) - 1) << b
                };
                if value {
                    cl.d[word] |= mask;
                } else {
                    cl.d[word] &= !mask;
                }
                bit = word_end;
            }
            cxl_write_cl_sync(cl_addr, &cl);
        }
    }

    /// Tries to Allocate at least `bytes` amount of consecutive memory.
    /// Overfits allocation based on the configured block size.
    pub fn try_alloc(&self, bytes: usize) -> Result<*mut [u8], allocator_api2::alloc::AllocError> {
        let need = bytes.div_ceil(self.block_size).max(1);

        self.lock.lock();
        trace!(
            "try_alloc(bytes:{bytes}) -> bit_map_start:{:p} need:{need}",
            self.bit_map_start
        );

        let start = match self.find_run(need) {
            Some(s) => s,
            None => {
                self.lock.unlock();
                return Err(allocator_api2::alloc::AllocError);
            }
        };
        self.set_span(start, need, true);
        self.lock.unlock();

        let mem_addr = unsafe { (self.free_memory_start as *mut u8).add(start * self.block_size) };
        trace!("try_alloc -> start_bit:{start} need:{need} addr:{mem_addr:p}");
        Ok(std::ptr::slice_from_raw_parts_mut(
            mem_addr,
            need * self.block_size,
        ))
    }

    pub fn free_blocks(&self, ptr: *mut [u8]) {
        let base = unsafe { ptr.as_ref().unwrap().as_ptr() as usize };
        let offset = base - (self.free_memory_start as usize);
        let start_bit = offset / self.block_size;
        let len_blocks = ptr.len().div_ceil(self.block_size).max(1);

        trace!(
            "free({ptr:p}) offset:{offset} -> start_bit:{start_bit} blocks:{len_blocks}"
        );

        self.lock.lock();
        self.set_span(start_bit, len_blocks, false);
        self.lock.unlock();
    }

    /// returns how many bytes are currently allocated.
    pub fn calc_used_space(&self) -> usize {
        self.lock.lock();

        let mut res = 0;

        for i in 0..self.bit_map_cls {
            let cl_addr = unsafe { self.bit_map_start.add(i) };
            let v = cxl_read_cacheline_sync(cl_addr);
            for j in 0..8 {
                res = res + (v.d[j].count_ones() as usize * self.block_size);
            }
        }

        self.lock.unlock();

        res
    }

    pub fn get_owned_memory_size(&self) -> usize {
        self.max_blocks * self.block_size
    }
}

impl CXLSharedState for CXLBitMapAlloc {
    fn required_cxl_shared_state_cachelines_static() -> usize {
        unimplemented!()
    }
    fn required_cxl_shared_state_cachelines_n(_n: usize) -> usize {
        unimplemented!()
    }
    fn required_cxl_shared_state_cachelines(&self) -> usize {
        (self.free_memory_start as usize - self.bit_map_start as usize) / 64
    }
    fn get_cxl_type_id() -> u64 {
        0x987654321
    }
}

unsafe impl Allocator for CXLBitMapAlloc {
    fn allocate(
        &self,
        layout: std::alloc::Layout,
    ) -> Result<std::ptr::NonNull<[u8]>, allocator_api2::alloc::AllocError> {
        match self.try_alloc(layout.size()) {
            Err(e) => Err(e),
            Ok(v) => Ok(NonNull::new(v).unwrap()),
        }
    }
    unsafe fn deallocate(&self, ptr: std::ptr::NonNull<u8>, layout: std::alloc::Layout) {
        self.free_blocks(std::ptr::slice_from_raw_parts_mut::<u8>(
            ptr.as_ptr(),
            layout.size(),
        ));
    }
}

//##########################
//  Tests
//#########################

#[cfg(test)]
mod tests {
    use super::*;
    use std::alloc::Layout;
    use std::collections::HashSet;

    fn make(block_size: usize, mem_size: usize) -> (CXLBitMapAlloc, *mut u8, Layout) {
        crate::core::host::set_machine_id(1);
        crate::core::host::set_machine_cnt(4);
        let layout = Layout::from_size_align(mem_size, 64).unwrap();
        let mem = unsafe { std::alloc::alloc(layout) };
        let alloc = CXLBitMapAlloc::try_new(mem as *mut Cacheline, block_size, mem_size, 4).unwrap();
        (alloc, mem, layout)
    }

    #[test]
    fn basic_alloc_free() {
        let block_size = 64;
        let (alloc, mem, layout) = make(block_size, block_size * 512 * 4);

        let a = alloc.try_alloc(8).unwrap();
        assert_eq!(a.len(), block_size);
        let b = alloc.try_alloc(block_size + 1).unwrap();
        assert_eq!(b.len(), 2 * block_size);
        assert_ne!(a.addr(), b.addr());
        assert_eq!(alloc.calc_used_space(), 3 * block_size);

        alloc.free_blocks(a);
        alloc.free_blocks(b);
        assert_eq!(alloc.calc_used_space(), 0);

        let mut seen = HashSet::new();
        for _ in 0..20 {
            let r = alloc.try_alloc(1).unwrap();
            assert!(seen.insert(r.addr()));
        }
        unsafe { std::alloc::dealloc(mem, layout) };
    }

    // Regression: allocations larger than 64 blocks (one u64 word) and larger
    // than 512 blocks (one bitmap cacheline) used to panic / be unimplemented.
    #[test]
    fn large_spans_cross_word_and_cacheline() {
        let block_size = 64;
        let (alloc, mem, layout) = make(block_size, block_size * 512 * 4);

        // Spans multiple u64 words within a cacheline.
        let big = alloc.try_alloc(70 * block_size).unwrap();
        assert_eq!(big.len(), 70 * block_size);
        // Spans a bitmap-cacheline boundary (> 512 blocks).
        let huge = alloc.try_alloc(600 * block_size).unwrap();
        assert_eq!(huge.len(), 600 * block_size);

        // Disjoint ranges.
        let (a, la) = (big.addr(), 70 * block_size);
        let (c, lc) = (huge.addr(), 600 * block_size);
        assert!(a + la <= c || c + lc <= a);
        assert_eq!(alloc.calc_used_space(), (70 + 600) * block_size);

        // Free the front block, a small alloc must reuse it (first-fit).
        alloc.free_blocks(big);
        assert_eq!(alloc.calc_used_space(), 600 * block_size);
        let small = alloc.try_alloc(1).unwrap();
        assert_eq!(small.addr(), a);

        alloc.free_blocks(small);
        alloc.free_blocks(huge);
        assert_eq!(alloc.calc_used_space(), 0);
        unsafe { std::alloc::dealloc(mem, layout) };
    }

    // init and attach must derive the identical layout.
    #[test]
    fn attach_matches_init() {
        let block_size = 64;
        let (alloc, mem, layout) = make(block_size, block_size * 512 * 4);
        let attached = CXLBitMapAlloc::from_cl(mem as *mut Cacheline);
        assert_eq!(alloc.bit_map_cls, attached.bit_map_cls);
        assert_eq!(alloc.max_blocks, attached.max_blocks);
        assert_eq!(alloc.free_memory_start, attached.free_memory_start);
        unsafe { std::alloc::dealloc(mem, layout) };
    }
}
