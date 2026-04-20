use crate::l0_api::mutex::{CXLMutex, PetersonLock};
use crate::l0_api::primitives::Cacheline;
use crate::l1_api::api::PersistantDataStructs;
use allocator_api2::alloc::Allocator;
use allocator_api2::alloc::Layout;
use llfree::TreeStats;
use llfree::{
    Alloc, Error, FrameId, Init, MAX_ORDER, MetaData, MetaSize, Request, Result, Stats, Tier,
    Tiering,
};
use llfree::{LLFree, TreesLock};
use log::error;
use std::marker::PhantomData;
use std::sync::Arc;

// ------------------
// CXL Shared Memory Allocator
// ------------------

/// Zone allocator, managing a range of memory at a given page frame offset.
pub struct CXLSharedAlloc<'a, A: Alloc<'a>> {
    pub alloc: A,
    pub offset: usize,
    _p: PhantomData<&'a ()>,
}

impl<'a, A: Alloc<'a>> Alloc<'a> for CXLSharedAlloc<'a, A> {
    fn name() -> &'static str {
        A::name()
    }
    fn new(
        frames: usize,
        init: Init,
        tiering: &Tiering,
        trees_lock: &'a dyn TreesLock,
        meta: MetaData<'a>,
    ) -> Result<Self> {
        Ok(Self {
            alloc: A::new(frames, init, tiering, trees_lock, meta)?,
            offset: 0,
            _p: PhantomData,
        })
    }

    fn metadata_size(tiering: &Tiering, frames: usize) -> MetaSize {
        A::metadata_size(tiering, frames)
    }
    unsafe fn metadata(&mut self) -> MetaData<'a> {
        unsafe { self.alloc.metadata() }
    }
    fn get(&self, frame: Option<FrameId>, flags: Request) -> Result<(FrameId, Tier)> {
        let frame = frame
            .map(|f| {
                f.0.checked_sub(self.offset)
                    .map(FrameId)
                    .ok_or(Error::Address)
            })
            .transpose()?;
        let (frame_id, tier) = self.alloc.get(frame, flags)?;
        Ok((FrameId(frame_id.0 + self.offset), tier))
    }
    fn put(&self, frame: FrameId, flags: Request) -> Result<()> {
        let frame = FrameId(frame.0.checked_sub(self.offset).ok_or(Error::Address)?);
        self.alloc.put(frame, flags)
    }
    fn frames(&self) -> usize {
        self.alloc.frames()
    }
    fn tree_stats(&self) -> TreeStats {
        self.alloc.tree_stats()
    }
    fn stats(&self) -> Stats {
        self.alloc.stats()
    }
    fn stats_at(&self, frame: FrameId, order: usize) -> Stats {
        let Some(frame) = frame.0.checked_sub(self.offset).map(FrameId) else {
            return Stats::default();
        };
        self.alloc.stats_at(frame, order)
    }
    fn is_free(&self, frame: FrameId, order: usize) -> bool {
        let Some(frame) = frame.0.checked_sub(self.offset).map(FrameId) else {
            return false;
        };
        self.alloc.is_free(frame, order)
    }
    fn drain(&self) {
        self.alloc.drain();
    }
}

impl<'a, A: Alloc<'a>> CXLSharedAlloc<'a, A> {
    pub fn create(
        offset: usize,
        frames: usize,
        init: Init,
        tiering: &Tiering,
        trees_lock: &'a dyn TreesLock,
        meta: MetaData<'a>,
    ) -> Result<Self> {
        if !offset.is_multiple_of(1 << MAX_ORDER) {
            error!("zone alignment");
            return Err(Error::Initialization);
        }
        Ok(Self {
            alloc: A::new(frames, init, tiering, trees_lock, meta)?,
            offset,
            _p: PhantomData,
        })
    }
}

impl<'a, A: Alloc<'a>> std::fmt::Debug for CXLSharedAlloc<'a, A> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.alloc.fmt(f)
    }
}

// ------------------
// Process Local Allocator
// ------------------

/// Based on the NvmAlloc which is a Persistent memory allocator, that is able to recover its state from the memory it manages.
/// Adapted to work on CXL shared memory.
pub struct CXLLocalAlloc<'a> {
    pub alloc: LLFree<'a>,
    pub lock: Box<dyn TreesLock>,
}

impl<'a> CXLLocalAlloc<'a> {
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

unsafe impl<'a> Allocator for CXLLocalAlloc<'a> {
    fn allocate(
        &self,
        layout: Layout,
    ) -> std::result::Result<std::ptr::NonNull<[u8]>, allocator_api2::alloc::AllocError> {
        // Grab a memory allocation
        // Set correct meta data
        unimplemented!()
    }

    unsafe fn deallocate(&self, ptr: std::ptr::NonNull<u8>, layout: Layout) {
        // Mark memory allocation as free?
        unimplemented!()
    }
}
