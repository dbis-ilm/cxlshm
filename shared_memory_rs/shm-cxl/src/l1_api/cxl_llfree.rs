use crate::cxl_write;
use crate::l0_api::primitives::{Cacheline, cxl_read_cacheline};
use allocator_api2::alloc::Allocator;
use allocator_api2::alloc::Layout;
use llfree::TreeStats;
use llfree::frame::Frame;
use llfree::{
    Alloc, Error, FrameId, Init, MAX_ORDER, MetaData, MetaSize, Request, Result, Stats, Tier,
    Tiering,
};
use log::error;
use std::marker::PhantomData;
use std::mem::transmute;
use std::time::SystemTime;

// ------------------
// CXL Shared Memory Allocator
// ------------------
//
// Host A
//
// Local Alloc
//
// CXL shared memory
// | [CL0] Header | [CL1-3] 2 Host Global Lock | [CLn] MetaData | [CLm] Free Space |
//
// Local Alloc
//
// Host B
//
// Other things we need to place: Free Logs? -> MetaData?

/// Header to describe persistent allocation state stored within CXL shared memory.
#[repr(align(64))]
struct Header {
    /// A magic number used to check if the persistent memory contains the allocator state
    magic: usize,
    /// The unix timestamp when this structure was created
    init_timestamp: SystemTime,
    /// The size used when this structure was initliazed
    init_param_size: usize,
}
impl Header {
    /// Magic marking the meta frame.
    const MAGIC: usize = 0x_dead_beef;

    pub fn init(ptr: *mut Header) {
        let addr = ptr as *mut Cacheline;
        cxl_write!( (addr => [(0, 0xde),(1, 0xad),(2, 0xbe),(3, 0xef)]) );
    }

    // TODO does align(64) already guarantee that we only get pointer that can be cast from a cacheline to this header?
    pub fn load(addr: *mut Header) -> Header {
        let cl = cxl_read_cacheline(addr as *const Cacheline);
        unsafe { transmute::<Cacheline, Header>(cl) } // TODO maybe make this transmute unchecked?
    }
}
//const _: () = assert!(core::mem::size_of::<Meta>() <= Frame::SIZE);
// TODO must be multiple of Cachelines?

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
    fn new(frames: usize, init: Init, tiering: &Tiering, meta: MetaData<'a>) -> Result<Self> {
        Ok(Self {
            alloc: A::new(frames, init, tiering, meta)?,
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
        meta: MetaData<'a>,
    ) -> Result<Self> {
        if !offset.is_multiple_of(1 << MAX_ORDER) {
            error!("zone alignment");
            return Err(Error::Initialization);
        }
        Ok(Self {
            alloc: A::new(frames, init, tiering, meta)?,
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
pub struct CXLLocalAlloc<'a, A: Alloc<'a>> {
    pub alloc: CXLSharedAlloc<'a, A>,
}

impl<'a, A: Alloc<'a>> CXLLocalAlloc<'a, A> {
    /// `zone` is the base addresss within the CXL shared memory. Typically aquired via mmap when backed by DAX.
    /// `forceReset` indicates that if already persistent data was found we should reinit regardless. Typically not the desired behaviour.
    ///
    pub fn create(
        cxl_shm_base: *mut u8,
        cxl_shm_size: usize,
        force_reset: bool,
        os_alloc: impl Allocator,
    ) -> Result<Self> {
        let (tiering, _) = Tiering::simple(1);

        // Steps
        // Go to start addr -> read first cacheline
        // Decide wether or not the header is broken

        // Cast all required pointers for metadata management
        let m = A::metadata_size(&tiering, cxl_shm_size);
        //if size_of_val(zone) < m.lower + Frame::SIZE
        //    || !(zone.as_ptr() as usize).is_multiple_of(Frame::SIZE << MAX_ORDER)
        //{
        //    error!("invalid memory region");
        //    return Err(Error::Initialization);
        //}

        //let (header, zone) = zone.split_last_mut().ok_or(Error::Memory)?;
        let meta = Header::load(cxl_shm_base as *mut Header);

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
            Init::Recover
        };

        // trees are restored from shared memory
        // TODO das ist aboluter quatsch
        let trees = unsafe { std::slice::from_raw_parts_mut(cxl_shm_base.add(64), cxl_shm_size - 8) };
        // lower & local need to be allcoated from OS memory.
        let lower = unsafe {
             std::slice::from_raw_parts_mut(
                os_alloc.allocate(Layout::from_size_align(m.lower, 64).unwrap()).unwrap().as_ptr() as *mut u8,
                m.lower
             )};
        let local = unsafe {
             std::slice::from_raw_parts_mut(
                os_alloc.allocate(Layout::from_size_align(m.local, 64).unwrap()).unwrap().as_ptr() as *mut u8,
                m.lower
             )};

        // Now create useable data structures for this process
        let metadata = MetaData {
            local,
            trees,
            lower,
        };

        let alloc = CXLSharedAlloc::create(
            0,
            cxl_shm_size,
            init,
            &tiering,
            metadata,
        )?;
        Ok(Self { alloc })
    }
}

impl<'a, A: Alloc<'a>> Alloc<'a> for CXLLocalAlloc<'a, A> {
    fn name() -> &'static str {
        A::name()
    }
    fn new(_frames: usize, _init: Init, _tiering: &Tiering, _meta: MetaData) -> Result<Self> {
        unimplemented!()
    }
    fn metadata_size(tiering: &Tiering, frames: usize) -> MetaSize {
        A::metadata_size(tiering, frames)
    }
    unsafe fn metadata(&mut self) -> MetaData<'a> {
        unsafe { self.alloc.metadata() }
    }
    fn get(&self, frame: Option<FrameId>, flags: Request) -> Result<(FrameId, Tier)> {
        self.alloc.get(frame, flags)
    }
    fn put(&self, frame: FrameId, flags: Request) -> Result<()> {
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
        self.alloc.stats_at(frame, order)
    }
    fn is_free(&self, frame: FrameId, order: usize) -> bool {
        self.alloc.is_free(frame, order)
    }
    fn drain(&self) {
        self.alloc.drain();
    }
}

impl<'a, A: Alloc<'a>> std::fmt::Debug for CXLLocalAlloc<'a, A> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.alloc.fmt(f)
    }
}


unsafe impl<'a, A: Alloc<'a>> Allocator for CXLLocalAlloc<'a, A> {
    fn allocate(&self, layout: Layout) -> std::result::Result<std::ptr::NonNull<[u8]>, allocator_api2::alloc::AllocError> {
        unimplemented!()
    }
    unsafe fn deallocate(&self, ptr: std::ptr::NonNull<u8>, layout: Layout) {
        unimplemented!()
    }
}
