use crate::l0_api::mutex::{CXLMutex, PetersonLock};
use crate::l0_api::primitives::Cacheline;
use crate::l1_api::cxl::PersistantDataStructs;
use allocator_api2::alloc::Allocator;
use allocator_api2::alloc::Layout;
use llfree::{Alloc, Init, MetaData, Result, Tiering};
use llfree::{LLFree, TreesLock};

// ------------------
// Process Local Allocator
// ------------------

/// Based on the NvmAlloc which is a Persistent memory allocator, that is able to recover its state from the memory it manages.
/// Adapted to work on CXL shared memory.
pub struct CXLAlloc<'a> {
    alloc: LLFree<'a>,
    lock: Box<dyn TreesLock>,
}

impl<'a> CXLAlloc<'a> {
    /// `cxl_shm_base` is the base addresss within the CXL shared memory. Typically aquired via mmap when backed by DAX.
    /// `cxl_shm_size` size of the complete CXL shared memory segment that this allocator can use.
    /// `forceReset` indicates that if already persistent data was found we should reinit regardless. Typically not the desired behaviour.
    pub fn create(
        cxl_shm_base: *mut u8,
        cxl_shm_size: usize,
        force_reset: bool,
        os_alloc: impl Allocator,
        tiering: Option<&Tiering>,
    ) -> Result<Box<Self>> {
        let default_tiering = Tiering::simple(1);
        let tiering = match tiering {
            Some(v) => v,
            None => &default_tiering.0,
        };

        // Cast all required pointers for metadata management
        let m = LLFree::metadata_size(&tiering, cxl_shm_size);
        // TODO size check
        //if size_of_val(zone) < m.lower + Frame::SIZE
        //    || !(zone.as_ptr() as usize).is_multiple_of(Frame::SIZE << MAX_ORDER)
        //{
        //    error!("invalid memory region");
        //    return Err(Error::Initialization);
        //}

        //let (header, zone) = zone.split_last_mut().ok_or(Error::Memory)?;

        // Load the persistent state from shared memory
        let persistent_state =
            PersistantDataStructs::load(cxl_shm_base as *mut Cacheline, force_reset);

        // Check if strucutres have valid init params
        let init = if force_reset {
            //let frames = header.frames.load(Acquire);
            //if header.magic.load(Acquire) != Header::MAGIC || frames != zone.len() {
            //    error!("no instance found");
            //    return Err(Error::Initialization);
            //}
            Init::FreeAll
        } else {
            //header.magic.store(Header::MAGIC, Release);
            //header.frames.store(zone.len(), Release);
            Init::VerifyTrees
        };

        // lower & local need to be allcoated from OS memory.
        let lower = unsafe {
            std::slice::from_raw_parts_mut(
                os_alloc
                    .allocate(Layout::from_size_align(m.lower, 4096).unwrap())
                    .unwrap()
                    .as_ptr() as *mut u8,
                m.lower,
            )
        };
        let local = unsafe {
            std::slice::from_raw_parts_mut(
                os_alloc
                    .allocate(Layout::from_size_align(m.local, 4096).unwrap())
                    .unwrap()
                    .as_ptr() as *mut u8,
                m.lower,
            )
        };

        // Now create useable data structures for this process
        let metadata = MetaData {
            local,
            trees: persistent_state.alloc_tree,
            lower,
        };

        let offset = persistent_state.free_space_start as usize / (2 << 20); // TODO check if this is correct

        let id = 0; // TODO

        let cxl_global_lock: Box<dyn TreesLock> =
            Box::new(PetersonLock::init(persistent_state.cl_locks, id).unwrap());

        // This is soooooooo ugly
        let lock_ptr = cxl_global_lock.as_ref() as &dyn TreesLock as *const dyn TreesLock;
        let alloc = LLFree::new(offset, init, &tiering, unsafe { &*lock_ptr }, metadata).unwrap();

        Ok(Box::new(Self {
            alloc,
            lock: cxl_global_lock,
        }))
    }
}

unsafe impl<'a> Allocator for CXLAlloc<'a> {
    fn allocate(
        &self,
        layout: Layout,
    ) -> std::result::Result<std::ptr::NonNull<[u8]>, allocator_api2::alloc::AllocError> {
        // Grab a memory allocation
        // Set correct meta data
        //unimplemented!()
        //let res = self.alloc.get(None, llfree::Request::new(0, Tier(0), None)).unwrap();
        //res.0
        unimplemented!()
    }

    unsafe fn deallocate(&self, ptr: std::ptr::NonNull<u8>, layout: Layout) {
        // Mark memory allocation as free?
        unimplemented!()
    }
}

//##########################
//  Tests
//#########################

#[cfg(test)]
mod tests {
    use std::os::fd::IntoRawFd;

use crate::utils::{DEFAULT_DEVDAX_PATH,DEFAULT_DEVDAX_MEM_SIZE,open_cxl_daxdev};
    use crate::l1_api::memory_management::{Flags, MemProvider, MemoryManager};
    use allocator_api2::alloc::{Allocator, Layout};
    use log::{debug, info};

    #[test]
    fn base() {
        env_logger::init();

        let (dev, size) = crate::utils::open_test_cxl_dev();
        info!("crate::utils::open_test_cxl_dev");

        let os_alloc = crate::l1_api::mm_alloc_os::OSAlloc::create();
        let cxl_alloc =
            crate::l1_api::mm_alloc_cxl_llfree::CXLAlloc::create(dev as *mut u8, size, true, os_alloc, None)
                .unwrap();
        info!("CXLAlloc::create");

        let alloc_res = cxl_alloc
            .allocate(Layout::from_size_align(8, 1).unwrap())
            .unwrap();
        info!("cxl_alloc.allocate");

        //cxl_alloc.alloc.get(None, request(0, 0)).unwrap();
    }

    /// Tests the API integration of the OSAlloc.
    #[test]
    fn api() {
        env_logger::init();

        let fd = open_cxl_daxdev(DEFAULT_DEVDAX_PATH).unwrap();

        let mem_prov = vec![MemProvider::cxl(fd.into_raw_fd(), DEFAULT_DEVDAX_MEM_SIZE)];
        let mm = MemoryManager::mm_init(mem_prov).unwrap();
        info!("> MemoryManager::mm_init");

        let mem_obj = mm
            .mm_malloc(Layout::from_size_align(8, 1).unwrap(), Flags::LOCATION_OS)
            .unwrap();
        info!("> os_alloc.mm_malloc");

        debug!("{:?}", mem_obj);

        assert!(mem_obj.owned_by_self());
    }
}
