use allocator_api2::alloc::Allocator;

use crate::{
    cxl_write,
    l0_api::cxl_primitives::{Cacheline, cxl_read_cacheline, cxl_write_cl},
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
        cxl_write!( (addr=>[(0, block_size), ( 1, memory_size), ( 2, hosts)]) );
        let mut next_cl = unsafe { addr.add(1) };
        // Locks
        //let lock = TournamentPetersonLock::init(next_cl, hosts);
        //next_cl = unsafe { next_cl.add(lock.required_cxl_shared_state_cachelines()) };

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
            //lock,
            last_bit_map_cl_idx: 0,
            bit_map_start: bit_map_start_cl,
            free_memory_start: next_cl,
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
        &mut self,
        cl: *mut Cacheline,
        cl_v: &mut Cacheline,
        cl_idx: usize,
        u64_idx: usize,
        u64_bit_offset: usize,
        requested_blocks: usize,
    ) -> *mut Cacheline {
        let global_start_bit_idx = (cl_idx * 512) + (u64_idx * 8) + u64_bit_offset;
        log::info!(
            "reserve_blocks: {cl_idx}->{cl:p} {global_start_bit_idx} {u64_idx}, {u64_bit_offset}, {requested_blocks}"
        );
        // Create Mask & combine with current cl then store that change
        let mask = CXLBitMapAlloc::create_alloc_mask(u64_bit_offset, requested_blocks);
        log::info!("reserve_blocks: mask => {mask:#64b}");
        cl_v.d[u64_idx] = cl_v.d[u64_idx] | mask;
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

    pub fn alloc(&mut self, bytes: usize) -> Result<*mut [u8], allocator_api2::alloc::AllocError> {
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
                            self.last_bit_map_cl_idx = cl_idx;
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
                                    self.last_bit_map_cl_idx = i;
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

        Err(allocator_api2::alloc::AllocError)
    }

    pub fn free_blocks(&self, ptr: *mut [u8]) {
        // Calc cacheline based on the fat pointer
        // BitMask can be calculated via the fat pointer size
    }
}

unsafe impl Allocator for CXLBitMapAlloc {
    fn allocate(
        &self,
        layout: std::alloc::Layout,
    ) -> Result<std::ptr::NonNull<[u8]>, allocator_api2::alloc::AllocError> {
        unimplemented!()
    }

    unsafe fn deallocate(&self, ptr: std::ptr::NonNull<u8>, layout: std::alloc::Layout) {
        unimplemented!()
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

        m = CXLBitMapAlloc::create_alloc_mask(32, 32);
        assert_eq!(m, ((1u64 << 32) - 1));
    }

    #[test]
    fn base() {
        let _ = env_logger::try_init();

        let block_size = CXL_ALLOC_MIN_SIZE;
        let mem_size = block_size * 512 * 3;
        let mem = unsafe { std::alloc::alloc(Layout::from_size_align(mem_size, 64).unwrap()) };
        info!("{mem:?}");

        let mut alloc =
            CXLBitMapAlloc::new(mem as *mut Cacheline, block_size, mem_size, 4).unwrap();
        info!("{alloc:?}");

        let first_8_bytes = alloc.alloc(8).unwrap();
        info!("{first_8_bytes:?}");
        let slice_ref: &mut [u8] = unsafe { first_8_bytes.as_mut().unwrap() };
        assert_eq!(block_size, first_8_bytes.len());
        for i in slice_ref {
            *i = 1;
        }

        let next_8_bytes = alloc.alloc(8).unwrap();
        info!("{next_8_bytes:?}");
        let slice_ref: &mut [u8] = unsafe { next_8_bytes.as_mut().unwrap() };
        assert_eq!(block_size, next_8_bytes.len());
        for i in slice_ref {
            *i = 1;
        }
        assert_ne!(first_8_bytes, next_8_bytes);
    }
}
