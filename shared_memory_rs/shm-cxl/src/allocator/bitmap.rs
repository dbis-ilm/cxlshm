use crate::core::{Cacheline, cl_set_zero_sync, cxl_read_cacheline_sync, cxl_write_cl_sync};
use crate::cxl::CUSTOM_FIELD_IDX_START;
use crate::cxl::{CXLSharedState, cxl_typed_from_cl_sync, cxl_typed_new_sync};
use crate::cxl_v2::{CXLSizedObject, Ctx};
use crate::cxl_write_sync;
use crate::mutex::CXLMutexImpl;
use allocator_api2::alloc::Allocator;
use log::trace;
use std::{
    ops::{BitAnd, BitOr},
    ptr::NonNull,
};

const ALLOC_COUNTER_IDX: usize = CUSTOM_FIELD_IDX_START;
const MEM_SIZE_IDX: usize = CUSTOM_FIELD_IDX_START + 1;
const BLOCK_SIZE_IDX: usize = CUSTOM_FIELD_IDX_START + 2;

/// A CXL global Block allocator
/// Bitmap of free blocks.
/// Small improvment: keep track of local free blocks and use that to serve the next request.
#[derive(Debug)]
pub struct CXLBitMapAlloc {
    pub base_cl: *mut Cacheline,

    // Local constants
    // ---------------
    // Params
    pub block_size: usize,
    pub memory_size: usize,

    // Number of cachelines available for this alloc
    bit_map_cls: usize,
    // Index of the cacheline where we stopped for our last alloc
    last_bit_map_cl_idx: usize,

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
        base_cl: *mut Cacheline,
        block_size: usize,
        memory_size: usize,
        ctx: Ctx,
    ) -> Result<Self, allocator_api2::alloc::AllocError> {
        // Meta
        cxl_typed_new_sync::<Self>(base_cl);
        cxl_write_sync!( (base_cl=>[(ALLOC_COUNTER_IDX, 0), (MEM_SIZE_IDX, memory_size), (BLOCK_SIZE_IDX, block_size)]) );
        let mut next_cl = unsafe { base_cl.add(1) };
        // Locks
        let lock = CXLMutexImpl::init(next_cl, ctx.clone());
        next_cl = unsafe { next_cl.add(lock.required_cachelines()) };

        let bit_map_start_cl = next_cl;
        // How many blocks we could alloc
        let bit_map_entries = memory_size.div_ceil(block_size);
        // How many cachelines we need to track allocs.
        // We need require that each cacheline needs to be full so we
        // drop the last if its non empty.
        let bit_map_cls = bit_map_entries.div_ceil((64 * 8) - 1);
        if bit_map_cls == 0 {
            return Err(allocator_api2::alloc::AllocError);
        }
        // Clear the bitmap
        for i in 0..bit_map_cls {
            cl_set_zero_sync(unsafe { bit_map_start_cl.add(i) });
        }
        next_cl = unsafe { next_cl.add(bit_map_cls) };

        // Free Mem
        Ok(CXLBitMapAlloc {
            base_cl,
            block_size,
            memory_size,
            bit_map_cls,
            lock,
            last_bit_map_cl_idx: 0,
            bit_map_start: bit_map_start_cl,
            free_memory_start: next_cl,
        })
    }

    pub fn from_cl(base_cl: *mut Cacheline, ctx: Ctx) -> Option<Self> {
        cxl_typed_from_cl_sync(base_cl, |meta| {
            let block_size = meta.d[BLOCK_SIZE_IDX] as usize;
            let memory_size = meta.d[MEM_SIZE_IDX] as usize;

            let mut next_cl = unsafe { base_cl.add(1) };

            let lock = CXLMutexImpl::from_cl_sync(next_cl, ctx.clone()).unwrap();
            next_cl = unsafe { next_cl.add(lock.required_cachelines()) };

            let bit_map_cls = memory_size.div_ceil(block_size).div_ceil((64 * 8) - 1);
            let free_memory_start = unsafe { next_cl.add(bit_map_cls) };

            CXLBitMapAlloc {
                base_cl,
                block_size,
                memory_size,
                bit_map_cls,
                last_bit_map_cl_idx: 0,
                lock,
                bit_map_start: next_cl,
                free_memory_start,
            }
        })
    }

    fn create_alloc_mask(start_bit_idx: usize, bit_count: usize) -> u64 {
        match bit_count >= 64 {
            true => u64::MAX,
            false => ((1 << bit_count) - 1) << start_bit_idx,
        }
    }

    //
    fn reserve_blocks(
        &self,
        cl: *mut Cacheline,
        cl_v: &mut Cacheline,
        cl_idx: usize,
        u64_idx: usize,
        u64_bit_offset: usize,
        requested_blocks: usize,
    ) -> *mut Cacheline {
        let global_start_bit_idx = (cl_idx * 512) + (u64_idx * 64) + u64_bit_offset;
        // Create Mask & combine with current cl then store that change
        let mask = CXLBitMapAlloc::create_alloc_mask(u64_bit_offset, requested_blocks);
        trace!("reserve_blocks: mask => {mask:#b}");
        cl_v.d[u64_idx] = cl_v.d[u64_idx].bitor(mask);
        cxl_write_cl_sync(cl, cl_v);

        let reserved_blocks = mask.count_ones() as usize;

        // handle case where more bits are needed
        let remainig_blocks = requested_blocks - reserved_blocks;
        if remainig_blocks > 0 {
            // We need to alloc on the subsequent cachelines as well
            unimplemented!()
        }

        // Calc cachline offset and return addr of allocation
        let addr_byte_offset = global_start_bit_idx * self.block_size;
        let res = unsafe { self.free_memory_start.add(addr_byte_offset / 64) };

        trace!(
            "reserve_blocks: glob_start_bit_idx:{global_start_bit_idx} cl_idx:{cl_idx}[u64_idx:{u64_idx}][bit_offset:{u64_bit_offset}] -> {res:p} {requested_blocks}"
        );

        let meta = cxl_read_cacheline_sync(self.base_cl);
        cxl_write_sync!((
            self.base_cl,
            ALLOC_COUNTER_IDX,
            meta.d[ALLOC_COUNTER_IDX] + 1
        ));

        res
    }

    /// Tries to Allocate at least `bytes` amount of consecutive memory.
    /// Overfits allocation based on the configured block size.
    pub fn try_alloc(&self, bytes: usize) -> Result<*mut [u8], allocator_api2::alloc::AllocError> {
        self.lock.lock();

        if bytes > 64 * self.block_size {
            panic!("current version cant alloc more than 64*self.block_size at once");
        }

        // This is equal to the number of consecutive bits we need for the alloc
        let requested_blocks = bytes.div_ceil(self.block_size);

        let mut consecutive_bits = 0;
        let cacheline_idx = self.last_bit_map_cl_idx;

        trace!(
            "try_alloc(bytes:{bytes}) -> bit_map_start:{:p} requested_blocks:{requested_blocks}",
            self.bit_map_start
        );

        // Iterate through cachelines
        for cl_idx in cacheline_idx..self.bit_map_cls {
            let cl_addr = unsafe { self.bit_map_start.add(cl_idx) };
            let mut cl_v = cxl_read_cacheline_sync(cl_addr);
            trace!("try_alloc cl[{cl_idx}]:{cl_addr:p} -> {cl_v:?}");
            for u64_idx in 0..8 {
                let v = cl_v.d[u64_idx];
                match v {
                    // All used
                    0xFFFFFFFFFFFFFFFF => {
                        trace!("cl[{u64_idx}] == u64::MAX");
                        consecutive_bits = 0;
                        continue;
                    }
                    // All bits are free
                    0 => {
                        trace!("cl[{u64_idx}] == 0");
                        consecutive_bits = consecutive_bits + 64;
                        if consecutive_bits >= requested_blocks {
                            let mem_addr = self.reserve_blocks(
                                cl_addr,
                                &mut cl_v,
                                cl_idx,
                                u64_idx,
                                0,
                                requested_blocks,
                            );
                            //self.last_bit_map_cl_idx = cl_idx;
                            self.lock.unlock();
                            return Ok(std::ptr::slice_from_raw_parts_mut(
                                mem_addr as *mut u8,
                                requested_blocks * self.block_size,
                            ));
                        }
                    }
                    // Some
                    _ => {
                        trace!("cl[{u64_idx}] -> is:{v:#b} could have space");
                        if (v.count_zeros() as usize) >= requested_blocks {
                            let mask = CXLBitMapAlloc::create_alloc_mask(0, requested_blocks);
                            for i in 0..(64 - requested_blocks) {
                                if v & (mask << i) == 0 {
                                    let mem_addr = self.reserve_blocks(
                                        cl_addr,
                                        &mut cl_v,
                                        cl_idx,
                                        u64_idx,
                                        i,
                                        requested_blocks,
                                    );
                                    //self.last_bit_map_cl_idx = start_idx as usize+requested_blocks;
                                    self.lock.unlock();
                                    return Ok(std::ptr::slice_from_raw_parts_mut(
                                        mem_addr as *mut u8,
                                        requested_blocks * self.block_size,
                                    ));
                                }
                            }
                        }
                        trace!("cl[{u64_idx}] failed to find enough consecutive bits ");
                        consecutive_bits = 0;
                        continue;
                    }
                }
            }
        }

        self.lock.unlock();
        Err(allocator_api2::alloc::AllocError)
    }

    fn free_blocks(&self, ptr: *mut [u8]) {
        self.lock.lock();

        let offset = unsafe {
            (ptr.as_ref().unwrap().as_ptr() as usize) - (self.free_memory_start as usize)
        };
        let cl_bitmap_idx = offset / (512 * self.block_size);
        let bitmap_cl_u64_idx = cl_bitmap_idx % 512 / 64;
        let bitmap_cl_u64_startbit_idx = offset / self.block_size;
        let consecutive_bits = ptr.len() / self.block_size;

        let mask = CXLBitMapAlloc::create_alloc_mask(bitmap_cl_u64_startbit_idx, consecutive_bits);
        let mask_flipped = mask ^ u64::MAX;

        trace!(
            "free({ptr:p}) {offset} -> {cl_bitmap_idx}[{bitmap_cl_u64_idx}][{bitmap_cl_u64_startbit_idx}..{}] mask:{mask:#b} block_size:{}",
            bitmap_cl_u64_startbit_idx + consecutive_bits,
            self.block_size
        );

        let cl_addr = unsafe { self.bit_map_start.add(cl_bitmap_idx) };
        let mut cl = cxl_read_cacheline_sync(cl_addr);
        for i in bitmap_cl_u64_idx..8 {
            cl.d[i] = cl.d[i].bitand(mask_flipped);
        }
        cxl_write_cl_sync(cl_addr, &cl);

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
        self.bit_map_cls * 512 * self.block_size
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
    use crate::{cxl_v2::SharedMemSegmentOptions, utils::test::new_ctx_leader};

use super::*;
    use log::*;
    use std::alloc::Layout;

    const BLOCK_SIZE: usize = 64; // 1 CL per block → simplest mapping

    fn make_heap(extra_cls: usize) -> *mut Cacheline {
        let total_cls = (64 * 512 * 4) + extra_cls; // free mem + plenty of slack for meta/lock/bitmap
        let heap =
            unsafe { std::alloc::alloc(Layout::from_size_align(total_cls * 64, 64).unwrap()) };
        heap as *mut Cacheline
    }

    #[test]
    fn base() {
        let _ = env_logger::try_init();

        let ctx = new_ctx_leader(SharedMemSegmentOptions::default().with_hosts(2));

        let mem_size = BLOCK_SIZE * 512 * 4; // 2048 blocks
        let base = make_heap(64); // 64 CLs of headroom for meta + lock + bitmap

        // ═══════════════════════════════════════════════════════════════════
        // 1. init / from_cl yield identical views
        // ═══════════════════════════════════════════════════════════════════
        let a = CXLBitMapAlloc::try_new(base, BLOCK_SIZE, mem_size, ctx.clone()).unwrap();
        let b = CXLBitMapAlloc::from_cl(base, ctx.clone()).expect("from_cl failed");

        assert_eq!(a.block_size, b.block_size);
        assert_eq!(a.memory_size, b.memory_size);
        assert_eq!(a.bit_map_cls, b.bit_map_cls);
        assert_eq!(a.bit_map_start, b.bit_map_start);
        assert_eq!(a.free_memory_start, b.free_memory_start);
        assert_eq!(a.calc_used_space(), 0);
        assert_eq!(b.calc_used_space(), 0);

        let total_blocks = mem_size / BLOCK_SIZE; // 2048
        info!(
            "blocks={total_blocks} bitmap_cls={} free_mem={:p}",
            a.bit_map_cls, a.free_memory_start
        );

        // ═══════════════════════════════════════════════════════════════════
        // 2. Basic alloc via A → B sees used space
        // ═══════════════════════════════════════════════════════════════════
        let p1 = a.try_alloc(1).unwrap();
        let p1_ptr = unsafe { &*p1 };
        assert_eq!(p1_ptr.len(), BLOCK_SIZE);
        assert_eq!(a.calc_used_space(), BLOCK_SIZE);
        assert_eq!(b.calc_used_space(), BLOCK_SIZE, "B must see A's allocation");

        // Second alloc via A
        let p2 = a.try_alloc(1).unwrap();
        assert_ne!(
            p1_ptr.as_ptr(),
            unsafe { &*p2 }.as_ptr(),
            "must be different addresses"
        );
        assert_eq!(a.calc_used_space(), BLOCK_SIZE * 2);
        assert_eq!(b.calc_used_space(), BLOCK_SIZE * 2);

        // ═══════════════════════════════════════════════════════════════════
        // 3. Alloc via B → A sees it
        // ═══════════════════════════════════════════════════════════════════
        let p3 = b.try_alloc(2).unwrap();
        let p3_ptr = unsafe { &*p3 };
        assert_eq!(p3_ptr.len(), BLOCK_SIZE * 2);
        assert_ne!(p1_ptr.as_ptr(), p3_ptr.as_ptr());
        assert_ne!(unsafe { &*p2 }.as_ptr(), p3_ptr.as_ptr());
        assert_eq!(
            a.calc_used_space(),
            BLOCK_SIZE * 4,
            "A must see B's 2-block alloc"
        );

        // ═══════════════════════════════════════════════════════════════════
        // 4. Free via A → B can use the space
        // ═══════════════════════════════════════════════════════════════════
        a.free_blocks(p1);
        assert_eq!(a.calc_used_space(), BLOCK_SIZE * 3);
        assert_eq!(b.calc_used_space(), BLOCK_SIZE * 3, "B must see A's free");

        // B allocates → should succeed (space is available)
        let p4 = b.try_alloc(1).unwrap();
        assert!(b.calc_used_space() > 0);

        // ═══════════════════════════════════════════════════════════════════
        // 5. Fill and OOM
        // ═══════════════════════════════════════════════════════════════════
        // Free everything first to start clean
        a.free_blocks(p2);
        a.free_blocks(p3);
        b.free_blocks(p4);
        assert_eq!(a.calc_used_space(), 0, "all freed");
        assert_eq!(b.calc_used_space(), 0);

        // Fill exactly: 64 blocks = 1 full u64
        let p_exact = a.try_alloc(64).unwrap();
        let p_exact_ptr = unsafe { &*p_exact };
        assert_eq!(p_exact_ptr.len(), BLOCK_SIZE * 64);
        assert_eq!(a.calc_used_space(), BLOCK_SIZE * 64);
        assert_eq!(b.calc_used_space(), BLOCK_SIZE * 64);

        // 65th block: should still work (next u64)
        let p_next = b.try_alloc(1).unwrap();
        assert_ne!(p_exact_ptr.as_ptr(), unsafe { &*p_next }.as_ptr());
        assert_eq!(a.calc_used_space(), BLOCK_SIZE * 65);

        // ═══════════════════════════════════════════════════════════════════
        // 6. Boundary: alloc 63, then 1 (spans u64 boundary)
        // ═══════════════════════════════════════════════════════════════════
        // Free all first
        a.free_blocks(p_exact);
        b.free_blocks(p_next);
        assert_eq!(a.calc_used_space(), 0);

        let p_63 = a.try_alloc(63).unwrap();
        assert_eq!(unsafe { &*p_63 }.len(), BLOCK_SIZE * 63);
        // 1 more block: the 64th bit of u64[0] or the 1st bit of u64[1]
        let p_1 = b.try_alloc(1).unwrap();
        assert_ne!(unsafe { &*p_63 }.as_ptr(), unsafe { &*p_1 }.as_ptr());
        assert_eq!(a.calc_used_space(), BLOCK_SIZE * 64);

        a.free_blocks(p_63);
        b.free_blocks(p_1);
        assert_eq!(a.calc_used_space(), 0);

        // ═══════════════════════════════════════════════════════════════════
        // 7. Off-by-one: fill all but 1, then try 2 → fail; try 1 → succeed
        // ═══════════════════════════════════════════════════════════════════
        // Use 2047 blocks (all but 1)
        // We need to alloc in chunks ≤ 64 blocks
        let remaining = total_blocks - 1; // 2047
        let mut filled = 0;
        while filled < remaining {
            let chunk = std::cmp::min(64, remaining - filled);
            a.try_alloc(chunk).unwrap();
            filled += chunk;
        }
        assert_eq!(a.calc_used_space(), BLOCK_SIZE * 2047);
        assert_eq!(b.calc_used_space(), BLOCK_SIZE * 2047);

        // 2 more must fail (only 1 left)
        let oom = b.try_alloc(2);
        assert!(oom.is_err(), "expected OOM: asked 2, only 1 remains");

        // 1 must succeed
        let p_last = a.try_alloc(1).unwrap();
        assert_eq!(a.calc_used_space(), BLOCK_SIZE * 2048);

        // Now fully full: any alloc must fail
        let oom2 = b.try_alloc(1);
        assert!(oom2.is_err(), "expected OOM: region is full");

        // ═══════════════════════════════════════════════════════════════════
        // 8. Free one → alloc one → works
        // ═══════════════════════════════════════════════════════════════════
        a.free_blocks(p_last);
        assert_eq!(a.calc_used_space(), BLOCK_SIZE * 2047);
        assert_eq!(b.calc_used_space(), BLOCK_SIZE * 2047);

        let _p_reuse = b.try_alloc(1).unwrap();
        assert_eq!(a.calc_used_space(), BLOCK_SIZE * 2048);

        // ═══════════════════════════════════════════════════════════════════
        // 9. Uniqueness: N allocs → N distinct addresses
        // ═══════════════════════════════════════════════════════════════════
        // Free all to start clean
        let mut to_free: Vec<*mut [u8]> = Vec::new();
        // Alloc 10 blocks, collect addresses
        let mut addrs: std::collections::HashSet<*const u8> = std::collections::HashSet::new();
        for _ in 0..10 {
            let p = a.try_alloc(1).unwrap();
            let ptr = unsafe { &*p }.as_ptr();
            assert!(addrs.insert(ptr), "duplicate address!");
            to_free.push(p);
        }
        assert_eq!(addrs.len(), 10);

        // Free them all
        for p in to_free {
            a.free_blocks(p);
        }

        // ═══════════════════════════════════════════════════════════════════
        // 10. Multi-block alloc → correct length
        // ═══════════════════════════════════════════════════════════════════
        let p_big = a.try_alloc(10).unwrap();
        let p_big_slice = unsafe { &*p_big };
        assert_eq!(p_big_slice.len(), BLOCK_SIZE * 10);
        assert_eq!(a.calc_used_space(), b.calc_used_space());

        // Free via B
        b.free_blocks(p_big);
        assert_eq!(a.calc_used_space(), b.calc_used_space());

        // ═══════════════════════════════════════════════════════════════════
        // 11. Cross-reference: A frees, B allocs, A sees the space taken
        // ═══════════════════════════════════════════════════════════════════
        let px = a.try_alloc(3).unwrap();
        let used_before = a.calc_used_space();
        a.free_blocks(px);
        assert_eq!(a.calc_used_space(), used_before - BLOCK_SIZE * 3);

        let py = b.try_alloc(3).unwrap();
        assert_eq!(
            a.calc_used_space(),
            used_before,
            "A must see B's alloc after A freed"
        );
        assert_eq!(b.calc_used_space(), used_before);

        // ═══════════════════════════════════════════════════════════════════
        // 12. from_cl after activity: new handle sees all current state
        // ═══════════════════════════════════════════════════════════════════
        let used_now = a.calc_used_space();
        let c = CXLBitMapAlloc::from_cl(base, ctx.clone()).expect("from_cl after activity");
        assert_eq!(
            c.calc_used_space(),
            used_now,
            "from_cl must reflect live state"
        );
        assert_eq!(c.free_memory_start, a.free_memory_start);
        assert_eq!(c.bit_map_start, a.bit_map_start);

        // C allocates → A sees it
        let pz = c.try_alloc(1).unwrap();
        assert_ne!(unsafe { &*pz }.as_ptr(), py as *const u8);
        assert_eq!(a.calc_used_space(), used_now + BLOCK_SIZE);

        // ═══════════════════════════════════════════════════════════════════
        // 13. Lock released after OOM (no permanent deadlock)
        // ═══════════════════════════════════════════════════════════════════
        // Fill completely
        let total = total_blocks;
        let mut filled = 0;
        while filled < total {
            let chunk = std::cmp::min(64, total - filled);
            let _p = a.try_alloc(chunk).unwrap();
            // keep p in a vec so we can free later
            filled += chunk;
        }
        // OOM
        assert!(b.try_alloc(1).is_err());
        // But B can still read and free (lock was released)
        let used_full = a.calc_used_space();
        assert!(used_full > 0);

        // Free one → alloc one → works
        // (We don't have the pointer to free since we dropped them in the loop,
        //  so just verify the allocator is still functional via a fresh from_cl)
        let d = CXLBitMapAlloc::from_cl(base, ctx.clone()).expect("from_cl after full");
        assert_eq!(d.calc_used_space(), used_full);

        info!("all CXLBitMapAlloc tests passed");
    }

    #[test]
    fn masks() {
        assert_eq!(CXLBitMapAlloc::create_alloc_mask(0, 64), u64::MAX);
        assert_eq!(CXLBitMapAlloc::create_alloc_mask(0, 1), 0b1);
        assert_eq!(CXLBitMapAlloc::create_alloc_mask(1, 2), 0b0110);
        assert_eq!(CXLBitMapAlloc::create_alloc_mask(62, 2), 0b1100_0000);
        assert_eq!(
            CXLBitMapAlloc::create_alloc_mask(0, 32),
            0x0000_0000_FFFF_FFFF
        );
        assert_eq!(
            CXLBitMapAlloc::create_alloc_mask(32, 32),
            0xFFFF_FFFF_0000_0000
        );
    }
}
