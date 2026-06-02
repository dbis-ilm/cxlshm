use allocator_api2::alloc::Allocator;
use llfree::TreesLock;

use crate::{
    cxl_write,
    l0_api::{
        cxl_mutex::TournamentPetersonLock,
        cxl_primitives::{CXLSharedState, Cacheline, cxl_read_cacheline, cxl_write_cl},
    },
};
use std::{
    ops::{BitAnd, BitOr},
    ptr::NonNull,
};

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

    // Number of cachelines available for this alloc
    bit_map_cls: usize,
    // Index of the cacheline where we stopped for our last alloc
    last_bit_map_cl_idx: usize,

    // Remote state
    // ------------
    lock: TournamentPetersonLock,

    //
    bit_map_start: *mut Cacheline,

    //
    free_memory_start: *mut Cacheline,
}

impl CXLBitMapAlloc {
    ///
    pub fn new(
        addr: *mut Cacheline,
        block_size: usize,
        memory_size: usize,
        hosts: usize,
    ) -> Result<Self, allocator_api2::alloc::AllocError> {
        // Meta
        cxl_write!( (addr=>[(0, block_size), (1, memory_size), (2, hosts)]) );
        let mut next_cl = unsafe { addr.add(1) };
        // Locks
        let lock = TournamentPetersonLock::init(next_cl, hosts);
        next_cl = unsafe { next_cl.add(lock.required_cxl_shared_state_cachelines()) };

        let bit_map_start_cl = next_cl;
        // How many blocks we could alloc
        let bit_map_entries = memory_size.div_ceil(block_size);
        // How many cachelines we need to track allocs.
        // We need require that each cacheline needs to be full so we
        // drop the last if its non empty.
        let bit_map_cls = bit_map_entries.div_ceil(64 * 8) - 1;
        if bit_map_cls == 0 {
            return Err(allocator_api2::alloc::AllocError);
        }
        next_cl = unsafe { next_cl.add(bit_map_cls) };

        // Free Mem
        Ok(CXLBitMapAlloc {
            block_size,
            memory_size,
            bit_map_cls,
            lock,
            last_bit_map_cl_idx: 0,
            bit_map_start: bit_map_start_cl,
            free_memory_start: next_cl,
        })
    }

    pub fn from_cl(base: *mut Cacheline) -> Self {
        let meta = cxl_read_cacheline(base);
        let mut next_cl = unsafe { base.add(1) };
        let block_size = meta.d[0] as usize;
        let memory_size = meta.d[1] as usize;
        let bit_map_cls = memory_size.div_ceil(block_size).div_ceil((64 * 8) - 1);
        let lock = TournamentPetersonLock::from_cl(next_cl);
        next_cl = unsafe { next_cl.add(lock.required_cxl_shared_state_cachelines()) };
        let free_memory_start = unsafe { next_cl.add(bit_map_cls) };
        CXLBitMapAlloc {
            block_size,
            memory_size,
            bit_map_cls,
            last_bit_map_cl_idx: 0,
            lock,
            bit_map_start: next_cl,
            free_memory_start,
        }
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
        let global_start_bit_idx = (cl_idx * 512) + (u64_idx * 8) + u64_bit_offset;
        log::info!(
            "reserve_blocks: glob_start_bit_idx:{global_start_bit_idx} cl_idx:{cl_idx}[u64_idx:{u64_idx}][bit_offset:{u64_bit_offset}] -> {requested_blocks}"
        );
        // Create Mask & combine with current cl then store that change
        let mask = CXLBitMapAlloc::create_alloc_mask(u64_bit_offset, requested_blocks);
        log::info!("reserve_blocks: mask => {mask:#b}");
        cl_v.d[u64_idx] = cl_v.d[u64_idx].bitor(mask);
        cxl_write_cl(cl, cl_v);

        let reserved_blocks = mask.count_ones() as usize;

        // handle case where more bits are needed
        let remainig_blocks = requested_blocks - reserved_blocks;
        if remainig_blocks > 0 {
            // We need to alloc on the subsequent cachelines as well
            unimplemented!()
        }

        // Calc cachline offset and return addr of allocation
        let addr_byte_offset = global_start_bit_idx * self.block_size;
        unsafe { self.free_memory_start.add(addr_byte_offset / 64) }
    }

    /// Tries to Allocate at least `bytes` amount of consecutive memory.
    /// Overfits allocation based on the configured block size.
    pub fn try_alloc(&self, bytes: usize) -> Result<*mut [u8], allocator_api2::alloc::AllocError> {
        self.lock.lock();

        // This is equal to the number of consecutive bits we need for the alloc
        let requested_blocks = bytes.div_ceil(self.block_size);

        let mut consecutive_bits = 0;
        let cacheline_idx = self.last_bit_map_cl_idx;

        log::info!("alloc: {bytes} bytes will need {requested_blocks} consecutive bits");

        // Iterate through cachelines
        for cl_idx in cacheline_idx..self.bit_map_cls {
            let cl_addr = unsafe { self.bit_map_start.add(cl_idx) };
            let mut cl_v = cxl_read_cacheline(cl_addr);
            log::info!("alloc: {cl_addr:p}: cacheline[{cl_idx}] -> {cl_v:?}");
            // TODO use avx instruction to check if all bits == 1?
            for u64_idx in 0..8 {
                let v = cl_v.d[u64_idx];
                match v {
                    // All used
                    0xFFFFFFFFFFFFFFFF => {
                        log::info!("cl[{u64_idx}] == u64::MAX");
                        consecutive_bits = 0;
                        continue;
                    }
                    // All bits are free
                    0 => {
                        log::info!("cl[{u64_idx}] == 0");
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
                        log::info!("cl[{u64_idx}] could have space");
                        if (v.count_zeros() as usize) >= requested_blocks {
                            let mut local_consec_counter = 0;
                            for i in 0..64 {
                                if v << i == 1 {
                                    local_consec_counter = 0;
                                    continue;
                                }
                                local_consec_counter = local_consec_counter + 1;
                                if local_consec_counter == requested_blocks {
                                    let mem_addr = self.reserve_blocks(
                                        cl_addr,
                                        &mut cl_v,
                                        cl_idx,
                                        u64_idx,
                                        local_consec_counter,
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
                        }
                        log::info!("cl[{u64_idx}] failed to find enough consecutive bits ");
                        consecutive_bits = 0;
                        continue;
                    }
                }
            }
        }

        self.lock.unlock();
        Err(allocator_api2::alloc::AllocError)
    }

    pub fn free_blocks(&self, ptr: *mut [u8]) {
        self.lock.lock();

        let offset = unsafe {
            (ptr.as_ref().unwrap().as_ptr() as usize) - (self.free_memory_start as usize)
        };
        let start_bit_idx = offset / self.block_size;
        let consecutive_bits = ptr.len() / self.block_size;
        let cl_offset = start_bit_idx / 512;
        let u64_offset = start_bit_idx % 512 / 64;
        log::info!(
            "free({ptr:p}) {offset} -> global_bit_idx:{start_bit_idx} for {consecutive_bits} at cl:{cl_offset}[{u64_offset}]"
        );

        let mask = CXLBitMapAlloc::create_alloc_mask(start_bit_idx, consecutive_bits);
        let mask_flipped = mask ^ u64::MAX;

        log::info!("free({ptr:p}) {mask:#b}");

        let cl_addr = unsafe { self.free_memory_start.add(cl_offset) };
        let mut cl = cxl_read_cacheline(cl_addr);
        for i in u64_offset..8 {
            cl.d[i] = cl.d[i].bitand(mask_flipped);
        }
        cxl_write_cl(cl_addr, &cl);

        self.lock.unlock();
    }
}

impl CXLSharedState for CXLBitMapAlloc {
    fn required_cxl_shared_state_cachelines_static() -> usize {
        unimplemented!()
    }
    fn required_cxl_shared_state_cachelines(&self) -> usize {
        (self.free_memory_start as usize - self.bit_map_start as usize) / 64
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
    use std::alloc::Layout;

    use crate::l1_api::mm_alloc_cxl::CXL_ALLOC_MIN_SIZE;

    use super::*;
    use log::*;

    #[test]
    fn masks() {
        let mut m = CXLBitMapAlloc::create_alloc_mask(0, 64);
        assert_eq!(m, u64::MAX);

        m = CXLBitMapAlloc::create_alloc_mask(31, 32);
        assert_eq!(m, ((1u64 << 32) - 1));

        m = CXLBitMapAlloc::create_alloc_mask(1, 2);
        assert_eq!(m, 0b0110);
    }

    #[test]
    fn base() {
        let _ = env_logger::try_init();

        let block_size = CXL_ALLOC_MIN_SIZE;
        let mem_size = block_size * 512 * 3;
        let mem = unsafe { std::alloc::alloc(Layout::from_size_align(mem_size, 64).unwrap()) };
        info!("{mem:?}");

        let alloc = CXLBitMapAlloc::new(mem as *mut Cacheline, block_size, mem_size, 4).unwrap();
        info!("{alloc:?}");

        let first_8_bytes = alloc.try_alloc(8).unwrap();
        info!("{first_8_bytes:?}");
        let slice_ref: &mut [u8] = unsafe { first_8_bytes.as_mut().unwrap() };
        assert_eq!(block_size, first_8_bytes.len());
        for i in slice_ref {
            *i = 1;
        }

        let next_32_bytes = alloc.try_alloc(32).unwrap();
        info!("{next_32_bytes:?}");
        let slice_ref: &mut [u8] = unsafe { next_32_bytes.as_mut().unwrap() };
        assert_eq!(block_size, next_32_bytes.len());
        for i in slice_ref {
            *i = 1;
        }
        assert_ne!(first_8_bytes, next_32_bytes);

        alloc.free_blocks(next_32_bytes);

        alloc.free_blocks(first_8_bytes);

        let first_8_bytes_again = alloc.try_alloc(8).unwrap();
        info!("{first_8_bytes_again:?}");
        let slice_ref: &mut [u8] = unsafe { first_8_bytes_again.as_mut().unwrap() };
        assert_eq!(block_size, first_8_bytes_again.len());
        for i in slice_ref {
            *i = 1;
        }
    }
}
