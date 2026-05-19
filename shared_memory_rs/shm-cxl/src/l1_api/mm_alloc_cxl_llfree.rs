use crate::l0_api::cxl_primitives::Cacheline;
use crate::l0_api::host::PeerID;
use crate::l1_api::cxl::PersistantDataStructs;
use allocator_api2::alloc::Allocator;
use allocator_api2::alloc::Layout;
use llfree::frame::Frame;
use llfree::{
    Alloc, FrameId, Init, LLFree, MetaData, Policy, Request, Result, TREE_FRAMES, Tier, Tiering,
    TreesLock,
};
use log::{error, info, warn};
use std::slice;

// ------------------
// Process Local Allocator
// ------------------

pub const CXL_ALLOC_MIN_SIZE: usize = 2 << 20;

/// Based on the NvmAlloc which is a Persistent memory allocator, that is able to recover its state from the memory it manages.
/// Adapted to work on CXL shared memory.
pub struct CXLAlloc<'a> {
    alloc: LLFree<'a>,
    lock: Box<dyn TreesLock>,
    start: *mut Cacheline,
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
    ) -> Result<Box<Self>> {
        assert!(cxl_shm_size >= CXL_ALLOC_MIN_SIZE);
        assert!(cxl_shm_size % CXL_ALLOC_MIN_SIZE == 0);
        assert!(cxl_shm_base.align_offset(CXL_ALLOC_MIN_SIZE) == 0);

        pub fn node_policy() -> Tiering {
            let tiers = [
                (Tier(0), 0), // any, not used by anyone
                (Tier(1), 1), // node
                (Tier(2), 1), // node
                (Tier(3), 1), // node
                (Tier(4), 1), // node
            ];

            #[track_caller]
            fn policy(requested: Tier, target: Tier, free: usize) -> Policy {
                warn!(
                    "Policy: {requested:?} -> {target:?} {free} at {:?}",
                    core::panic::Location::caller()
                );
                if target.0 == 0 {
                    return Policy::Demote;
                }
                if requested == target {
                    return match free {
                        f if f >= TREE_FRAMES / 2 => Policy::Match(1), // half free
                        f if f >= TREE_FRAMES / 64 => Policy::Match(u8::MAX), // almost allocated
                        _ => Policy::Match(0), // low free count -> causes frequent reservations
                    };
                }
                Policy::Invalid
            }

            Tiering::new(&tiers, Tier(0), policy)
        }

        let tiering = node_policy();

        // Cast all required pointers for metadata management
        let pages = cxl_shm_size / Frame::SIZE; // CXL_ALLOC_SIZE
        info!("pages: {pages}");
        let m = LLFree::metadata_size(&tiering, pages);

        // Load the persistent state from shared memory
        // TODO this should be a param instead of discovery here inside the alloc?
        let persistent_state =
            PersistantDataStructs::load(cxl_shm_base as *mut Cacheline, force_reset, &m);

        let persistent_size = unsafe {
            persistent_state
                .cl_free_space_start
                .offset_from(cxl_shm_base.cast())
        };
        assert!(persistent_size > 0);
        let remaining_pages = pages - (persistent_size as usize).div_ceil(Frame::SIZE);

        // Check if strucutres have valid init params
        let init = if force_reset {
            Init::FreeAll
        } else {
            Init::VerifyTrees
        };

        // lower & local need to be allcoated from OS memory.
        let lower = unsafe {
            std::slice::from_raw_parts_mut(
                os_alloc
                    .allocate(Layout::from_size_align(m.lower, 64).unwrap())
                    .unwrap()
                    .as_ptr() as *mut u8,
                m.lower,
            )
        };
        let local = unsafe {
            std::slice::from_raw_parts_mut(
                os_alloc
                    .allocate(Layout::from_size_align(m.local, 64).unwrap())
                    .unwrap()
                    .as_ptr() as *mut u8,
                m.local,
            )
        };

        // Now create useable data structures for this process
        let metadata = MetaData {
            local,
            trees: persistent_state.alloc_tree,
            lower,
        };

        // This is soooooooo ugly
        let cxl_global_lock: Box<dyn TreesLock> = Box::new(persistent_state.mutex);
        let lock_ptr = cxl_global_lock.as_ref() as &dyn TreesLock as *const dyn TreesLock;

        let alloc = LLFree::new(
            remaining_pages,
            init,
            &tiering,
            unsafe { &*lock_ptr },
            metadata,
        )
        .unwrap();
        info!("{alloc:?}");

        Ok(Box::new(Self {
            alloc,
            lock: cxl_global_lock,
            start: persistent_state.cl_free_space_start,
        }))
    }
}

unsafe impl<'a> Allocator for CXLAlloc<'a> {
    fn allocate(
        &self,
        layout: Layout,
    ) -> std::result::Result<std::ptr::NonNull<[u8]>, allocator_api2::alloc::AllocError> {
        let size_align = layout.size().max(layout.align());
        let pages = size_align.div_ceil(Frame::SIZE);
        // 2^oder == pages
        let order = pages.ilog2() as usize;

        let node = PeerID::whoami().machine_id;

        let request = Request::new(order, Tier(node as _), Some(0)); // was Some(0) -> Fails
        info!("get {request:?}");

        let (page, tier) = self
            .alloc
            .get(None, request)
            .map_err(|_| allocator_api2::alloc::AllocError)?;

        assert!(tier == Tier(node as _) || tier == Tier(4));
        if tier == Tier(4) {
            // TODO: mmap!
        }

        let pointer = unsafe { self.start.cast::<u8>().add(page.0 * Frame::SIZE) };
        assert!(!pointer.is_null());

        unsafe {
            Ok(std::ptr::NonNull::new_unchecked(slice::from_raw_parts_mut(
                pointer,
                layout.size(),
            )))
        }
    }

    unsafe fn deallocate(&self, ptr: std::ptr::NonNull<u8>, layout: Layout) {
        let byte_offset = unsafe { ptr.as_ptr().offset_from(self.start.cast()) };
        if byte_offset < 0 {
            error!("Out of range");
            return;
        }
        let frame = byte_offset as usize / Frame::SIZE;

        let size_align = layout.size().max(layout.align());
        let pages = size_align.div_ceil(Frame::SIZE);
        // 2^oder == pages
        let order = pages.ilog2() as usize;
        let node = PeerID::whoami().machine_id;

        let request = Request::new(order, Tier(node as _), Some(0));
        info!("put {request:?}");

        if let Err(e) = self.alloc.put(FrameId(frame), request) {
            error!("Free failed {e:?}");
        }
    }
}

//##########################
//  Tests
//#########################

#[cfg(test)]
mod tests {
    use crate::l1_api::memory_management::{ExternalMemProvider, Flags, MemoryManager};
    use crate::utils::{DEFAULT_DEVDAX_MEM_SIZE, DEFAULT_DEVDAX_PATH, open_cxl_daxdev};
    use allocator_api2::alloc::{Allocator, Layout};
    use llfree::{Alloc, TREE_FRAMES, frame::Frame};
    use log::{debug, info, error};
    use std::os::fd::IntoRawFd;
    use std::ptr::NonNull;

    #[test]
    fn base() {
        env_logger::init();

        let (dev, size) = crate::utils::open_test_cxl_dev();
        info!("crate::utils::open_test_cxl_dev");

        let os_alloc = crate::l1_api::mm_alloc_os::OSAlloc::create();
        let cxl_alloc = crate::l1_api::mm_alloc_cxl_llfree::CXLAlloc::create(
            dev as *mut u8,
            size,
            true,
            os_alloc,
        )
        .unwrap();
        info!("CXLAlloc::create");

        assert_eq!(
            cxl_alloc.alloc.frames(),
            cxl_alloc.alloc.stats().free_frames
        );

        let alloc_1_layout = Layout::from_size_align(8, 1).unwrap();
        let alloc_res = cxl_alloc.allocate(alloc_1_layout).unwrap();
        info!("cxl_alloc.allocate(1)");

        let ptr = NonNull::new(alloc_res.as_ptr() as *mut u8).unwrap();
        unsafe { cxl_alloc.deallocate(ptr, alloc_1_layout) };
        info!("cxl_alloc.deallocate(1)");

        assert_eq!(
            cxl_alloc.alloc.frames(),
            cxl_alloc.alloc.stats().free_frames
        );

        let alloc_2_layout = Layout::from_size_align(8, 2 << 20).unwrap();
        let alloc_res2 = cxl_alloc.allocate(alloc_2_layout).unwrap();
        info!("cxl_alloc.allocate(2)");

        let ptr2 = NonNull::new(alloc_res2.as_ptr() as *mut u8).unwrap();
        unsafe { cxl_alloc.deallocate(ptr2, alloc_2_layout) };
        info!("cxl_alloc.deallocate(2)");

        assert_eq!(
            cxl_alloc.alloc.frames(),
            cxl_alloc.alloc.stats().free_frames
        );

        let mut allocs = Vec::new();
        let byte_size = TREE_FRAMES * Frame::SIZE;
        let layout = Layout::from_size_align(byte_size, byte_size).unwrap();
        for _ in 0..cxl_alloc.alloc.frames() / TREE_FRAMES {
            match cxl_alloc.allocate(layout) {
                Ok(ptr) => allocs.push(ptr.as_ptr() as *mut u8 as usize),
                Err(e) => error!("{e:?} -> {:?}", cxl_alloc.alloc),
            }
        }
        allocs.sort();
        // Unique check
        assert!(allocs.array_windows::<2>().all(|[a, b]| a != b));

        for alloc in allocs {
            unsafe { cxl_alloc.deallocate(NonNull::new(alloc as *mut u8).unwrap(), layout) };
        }

        assert_eq!(
            cxl_alloc.alloc.frames(),
            cxl_alloc.alloc.stats().free_frames
        );
    }

    /// Tests the API integration of the OSAlloc.
    #[test]
    fn api() {
        env_logger::init();

        let fd = open_cxl_daxdev(DEFAULT_DEVDAX_PATH).unwrap();

        let mem_prov = vec![ExternalMemProvider::cxl(
            fd.into_raw_fd(),
            DEFAULT_DEVDAX_MEM_SIZE,
        )];
        let mm = MemoryManager::mm_init(mem_prov).unwrap();
        info!("> MemoryManager::mm_init");

        let mem_obj = mm
            .mm_malloc(Layout::from_size_align(8, 1).unwrap(), Flags::LOCATION_CXL)
            .unwrap();
        info!("> os_alloc.mm_malloc");

        debug!("{:?}", mem_obj);

        assert!(mem_obj.owned_by_self());
    }
}
