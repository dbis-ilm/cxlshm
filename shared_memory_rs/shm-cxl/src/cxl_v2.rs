use crate::allocator::MemOptions;
use crate::allocator::opts::MemManager;
use crate::com::ComOptions;
use crate::com::opts::ComManager;
use crate::core::host::{LEADER_ID, MAX_HOSTS, PeerID};
use crate::core::{Cacheline, SegmentOffset};
use crate::cxl::{CXLSharedState, CXLSharedStateHeader};
use crate::mutex::{CXLMutexGuarded, CXLMutexImpl, MutexOptions};
use crate::utils::init_n_host_ids;
use log::debug;
use std::sync::Arc;

// ------------------------------------------------------
// CXLSizedObject trait
// ------------------------------------------------------

/// A trait that allows calcuation of the actual size of a CXL resident data structure.
/// Copy + Clone are here to enforece that state for CXL objects actually resides in CXL shared memory
/// and not in the struct itself.
pub trait CXLSizedObject: std::fmt::Debug {
    fn required_cachelines(&self) -> usize;
    // by default should use: cxl_typed_get_size_cl::<T>(self.base_cl) as usize
    fn required_bytes(&self) -> usize {
        self.required_cachelines() * 64
    }

    // Type ID
    // During recovery or from_cl this should be checked
    //fn type_id() -> u64;

    // During recover of from_cl this should be validated as well
    //fn checksum()->

    // fn new() calls new or from_cl depending on id
    // fn new_with_alloc(A: impl Alloc, ctx) -> new()
    // fn from_cl(base_cl, ctx) -> T Panics if not T
    // fn init(base_cl, ctx) -> T
}

// ------------------------------------------------------
// SharedMemContxtOptions
// ------------------------------------------------------

/*
 * ENV Vars
 *
 * CXL_NUM_HOSTS = <INT>   How many hosts to expect when running init
 *
 */

///Options used when creating a CXL Shared Memomry Segment.
///
/// If `num_hosts` is not set it will be derived from the CXL_NUM_HOSTS env var if that is set.
///
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct SharedMemSegmentOptions {
    // How many hosts are expected to join
    pub num_hosts: usize,
    // Instead of using the base_cl as the offset we use 0
    pub use_offset_zero: bool,
    // Communication (Barrier, Mutex, IPC, Pipes, MPI functions?)
    pub com: ComOptions,
    // Memory Management (Allocation)
    pub mem: MemOptions,
    // Global Lock options
    pub mutex: MutexOptions,
}
impl SharedMemSegmentOptions {
    /// Default options contain:
    /// Com:
    ///     Barrier
    ///     Lock
    /// Mem:
    ///     None
    pub fn default() -> Self {
        let num_hosts = std::env::var("CXL_NUM_HOSTS")
            .unwrap_or(MAX_HOSTS.to_string())
            .parse::<usize>()
            .unwrap();
        SharedMemSegmentOptions {
            com: ComOptions::default(),
            mem: MemOptions::default(),
            mutex: MutexOptions::default(),
            use_offset_zero: false,
            num_hosts,
        }
    }
    pub fn with_hosts(mut self, hosts: usize) -> Self {
        self.num_hosts = hosts;
        self
    }
    pub fn with_com_opts(mut self, com_opts: ComOptions) -> Self {
        self.com = com_opts;
        self
    }
    pub fn with_mem_opts(mut self, mem_opts: MemOptions) -> Self {
        self.mem = mem_opts;
        self
    }
    pub fn with_mutex_opts(mut self, mutex_opts: MutexOptions) -> Self {
        self.mutex = mutex_opts;
        self
    }
    pub fn with_zero_offset(mut self) -> Self {
        self.use_offset_zero = true;
        self
    }
}

impl CXLSizedObject for SharedMemSegmentOptions {
    fn required_cachelines(&self) -> usize {
        self.com.required_cachelines() + self.mem.required_cachelines()
    }
}

// ------------------------------------------------------
// Context for an instance of a CXLSharedMemory context
// ------------------------------------------------------

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct RuntimeContext {
    // Global offset to use when reconstructing pointers or creating SegmentOffsets
    pub mem_offset: u64,
    // This machines ID on the segment
    id: PeerID,
    // TODO used when trying to recover to determine if the segment is the same we expect
    pub recover_magic: u64,
    // The config used when creating this segment
    pub config: SharedMemSegmentOptions,
}

impl RuntimeContext {
    pub fn new(config: SharedMemSegmentOptions, mem_offset: u64, id: PeerID) -> Self {
        let effective_offset = if config.use_offset_zero {
            0
        } else {
            mem_offset
        };
        RuntimeContext {
            mem_offset: effective_offset,
            id,
            recover_magic: u64::MAX, // unused
            config,
        }
    }

    pub fn default_segment_options(mem_offset: u64, id: PeerID) -> Self {
        RuntimeContext {
            mem_offset,
            id,
            recover_magic: u64::MAX, // unused
            config: SharedMemSegmentOptions::default(),
        }
    }

    pub fn default_leader() -> Self {
        RuntimeContext {
            mem_offset: 0,
            id: PeerID::from_machine_id(LEADER_ID as u16),
            recover_magic: u64::MAX, // unused
            config: SharedMemSegmentOptions::default(),
        }
    }

    /// Instead of calling init oder from_cl we try to recover our state after a crash
    pub fn with_recovery(_magic: u64) -> Self {
        unimplemented!();
    }
    #[inline]
    pub fn cl_to_offset(&self, cl: *mut Cacheline) -> SegmentOffset {
        (cl as u64 - self.mem_offset) / 64
    }
    #[inline]
    pub fn offset_to_cl(&self, offset: SegmentOffset) -> *mut Cacheline {
        unsafe { (self.mem_offset as *mut Cacheline).byte_add(offset as usize) }
    }

    /// Number of hosts present
     #[inline]
    pub fn num_hosts(&self) -> usize {
        self.config.num_hosts
    }

    /// id within this context, derived from the PeerID. 1-based.
    #[inline]
    pub fn id(&self) -> usize {
        self.id.machine_id.into()
    }

    /// self.id == LEADER_ID
    #[inline]
    pub fn is_leader(&self) -> bool {
        self.id.machine_id == LEADER_ID as u16
    }

    /// `self.id()` converted to an index. id() is 1-based so just applies -1.
    #[inline]
    pub fn idx(&self) -> usize {
        (self.id() - 1).into()
    }
}

/// Reference to the process-local RuntimeContext.
/// SAFETY: the context must be treated as immutable after construction
/// and must outlive every object holding this inside this library!
#[derive(Debug, Clone)]
pub struct Ctx(Arc<RuntimeContext>);

impl Ctx {
    pub fn new(rc: RuntimeContext) -> Self {
        Ctx(Arc::new(rc))
    }
}

impl std::ops::Deref for Ctx {
    type Target = RuntimeContext;
    #[inline]
    fn deref(&self) -> &RuntimeContext {
        &self.0
    }
}

// ------------------------------------------------------
// v3
// ------------------------------------------------------

// Represents the context in which objects are created
pub struct CXLSegment {
    // Starting cacheline
    base_cl: *mut Cacheline,

    context: RuntimeContext,
}

impl CXLSegment {
    /// Main entrypoint.
    /// Attach (or create) a `CXLSegment` at the specified location using the given parameters.
    pub fn attach_or_create(_base_cl: *mut Cacheline, _size: usize) -> Option<Self> {
        None
    }

    /// Reserve space for an object whoose size is given by its options.
    /// Creates correct metadata which allows discovery for other participating hosts.
    pub fn reserve_for_cxl_obj(&self, opts: impl CXLSizedObject) {
        let _required_size = opts.required_cachelines();
        // Layout:
        // *&base_cl
        // ---
        // Meta: ObjID, Refs, <->, NextFreeCL?
        // ---
        // Config <->
        // ---
        // Object
        // ---
        // *&NextFreeCL
    }
}

// ------------------------------------------------------
// CXLSharedMemSegment
// ------------------------------------------------------

#[derive(Debug)]
pub struct CXLSharedMemSegment {
    // Start address of this context
    pub base_cl: *mut Cacheline,

    pub header: CXLSharedStateHeader,

    // A segment global used to guard creation of new objects on this segment
    // NOTE not meant to be used outside of this lib. If a user wants a lock they shall create one on the segment.
    pub lock: CXLMutexImpl,

    // Bundles communication primitives
    pub com: ComManager,

    // Bundles memory management primitives
    pub mem: MemManager,

    // The configuration
    // Also contains offset and id on the segment
    // NOTE must be last to ensure pointer is valid during lifetime of other members
    pub context: Ctx,
}

/// Creates a CXL shared memory segment starting at `base_cl` with size `size`.
/// Uses `options` for data structure creation.
///
/// Panics when invalid options have been set.
/// Check `SharedMemSegmentOptions`for more information about options.
///
/// Env vars:
///     CXL_NUM_HOSTS
pub fn create_shared_memory_segment(
    base_cl: *mut Cacheline,
    size: usize,
    options: SharedMemSegmentOptions,
) -> CXLSharedMemSegment {
    debug!("create_shared_memory_segment(base_cl={base_cl:p}, size={size}, options={options:?})");
    if options.num_hosts == 0 {
        panic!("num_hosts cant be 0!");
    }

    //. Check if structs already present
    //      Check if they match what we expect
    // If not
    //  ->  init_host_ids
    //  -> Host1 -> Create shared state
    //  -> !Host1 -> Wait for init
    //

    // TODO implement recovery path

    let machine_id = if options.num_hosts == 1 {
        LEADER_ID as u16
    } else {
        // Blocking call to sync all participating hosts
        init_n_host_ids(base_cl, options.num_hosts as u16, Some(30_000))
    };

    // Heap context object
    let ctx = Ctx::new(RuntimeContext::new(
        options,
        base_cl as u64,
        PeerID::from_machine_id(machine_id),
    ));

    // Next is com followed by mem
    let (header, global_lock, com, mem) = if ctx.is_leader() {
        // First Element is the header
        let header_cl = base_cl;
        let header = CXLSharedStateHeader::init(header_cl, size, ctx.num_hosts() as u16);
        let mut next_cl = unsafe { header_cl.add(header.required_cachelines()) };

        // Init global lock
        let global_lock = CXLMutexImpl::init(next_cl, ctx.clone());
        next_cl = unsafe { next_cl.add(global_lock.required_cachelines()) };

        // Init com
        let com = ComManager::init(next_cl, ctx.clone());
        next_cl = unsafe { next_cl.add(com.required_cxl_shared_state_cachelines()) };

        // Init mem
        let mem = MemManager::init(next_cl, ctx.clone());

        // Mark as cxl shared state header as correctly initialized
        CXLSharedStateHeader::set_finished(header_cl);

        (header, global_lock, com, mem)
    } else {
        // this is still race condition prone...
        std::thread::sleep(std::time::Duration::from_millis(50));

        let header = CXLSharedStateHeader::blocking_from_cl_sync(base_cl);
        let mut next_cl = unsafe { base_cl.add(header.required_cachelines()) };

        // Init global lock
        let global_lock = CXLMutexImpl::from_cl_sync(next_cl, ctx.clone()).unwrap();
        next_cl = unsafe { next_cl.add(global_lock.required_cachelines()) };

        // Init com
        let com = ComManager::from_cl_sync(next_cl, ctx.clone()).unwrap();
        next_cl = unsafe { next_cl.add(com.required_cxl_shared_state_cachelines()) };

        // Init mem
        let mem = MemManager::from_cl_sync(next_cl, ctx.clone()).unwrap();

        (header, global_lock, com, mem)
    };

    let segment = CXLSharedMemSegment {
        base_cl,
        context: ctx,
        header,
        com,
        mem,
        lock: global_lock,
    };

    segment.com.barrier.wait_for_all();

    segment
}

impl CXLSharedMemSegment {
    /// Thread local ID
    pub fn id(&self) -> u16 {
        self.context.id.machine_id
    }

    /// Checks if this Thread local ID is equal to the leader ID
    pub fn is_leader(&self) -> bool {
        self.id() == LEADER_ID as u16
    }

    /// How many hosts are activly participating here
    pub fn num_hosts(&self) -> usize {
        self.context.config.num_hosts
    }

    /// Returns base_cl + size
    pub fn next_free_cl(&self) -> *mut Cacheline {
        unsafe { self.base_cl.add(self.required_cachelines()) }
    }

    /// Converts `cl` to an offset within this segment
    pub fn to_offset(&self, cl: *mut Cacheline) -> SegmentOffset {
        self.context.cl_to_offset(cl)
    }

    /// Converts `cl` to an offset within this segment
    pub fn to_ptr(&self, offset: SegmentOffset) -> *mut Cacheline {
        self.context.offset_to_cl(offset)
    }

    /// Wait for all other hosts to join this barrier call
    pub fn barrier_all(&self) {
        self.com.barrier.wait_for_all();
    }

    //  ------------
    // Experimental
    //  ------------

    /// Create the given object
    pub fn create_object(&self) {
        let _g = self.lock.lock_guard();

        unimplemented!()
    }

    /// Use this to check if the shared state structure has the expected magic value when
    /// trying to recover.
    pub fn recovery_magic(&self) -> u64 {
        //self.header.init_timestamp.
        0x69
    }

    /// Instead of sharing u64 and calling from_cl we could offer this to make cross thread sharing easier?
    pub fn local_clone() {
        // Call from_cl on all active elements?
    }
}

impl CXLSharedState for CXLSharedMemSegment {
    fn required_cxl_shared_state_cachelines_static() -> usize {
        unimplemented!()
    }
    fn required_cxl_shared_state_cachelines_n(_n: usize) -> usize {
        unimplemented!()
    }
    fn required_cxl_shared_state_cachelines(&self) -> usize {
        //self.header.required_cachelines() + self.com.required_cxl_shared_state_cachelines()
        //+ match self.mem {
        //    Some(m) => m.required_cxl_shared_state_cachelines(),
        //    None => 0,
        //}
        unimplemented!()
    }
    fn get_cxl_type_id() -> u64 {
        0x11211
    }
}

impl CXLSizedObject for CXLSharedMemSegment {
    fn required_cachelines(&self) -> usize {
        self.header.required_cachelines()
            + self.lock.required_cachelines()
            + self.com.required_cxl_shared_state_cachelines()
            + self.mem.required_cachelines()
    }
}

#[cfg(test)]
mod test {
    use crate::allocator::os::OSAlloc;
    use crate::core::Cacheline;
    use crate::cxl_v2::{SharedMemSegmentOptions, create_shared_memory_segment};
    use allocator_api2::alloc::Allocator;

    #[test]
    fn base() {
        //
        // NOTE To run this test the from_cl_sync need to not try to set global stuff...
        //
        let _ = env_logger::try_init();

        let mem_size = 0x1_000_000_000;
        let mem_request = std::alloc::Layout::from_size_align(mem_size, 64).unwrap();
        let os_alloc = OSAlloc::create();
        let mem = os_alloc.allocate(mem_request).unwrap();
        let base_cl = mem.as_ptr() as *mut Cacheline;

        let options = SharedMemSegmentOptions::default();
        let cxl_seg = create_shared_memory_segment(base_cl, mem_size, options);

        /*
        let cxl_seg_2 = CXLSharedMemSegment::from_cl_sync(base_cl);

        assert_eq!(cxl_seg.base, cxl_seg_2.base);
        assert_eq!(cxl_seg.cl_alloc, cxl_seg_2.cl_alloc);
        assert_eq!(cxl_seg.cl_barrier, cxl_seg_2.cl_barrier);
        assert_eq!(cxl_seg.cl_ipc, cxl_seg_2.cl_ipc);
        assert_eq!(cxl_seg.cl_named_pipes_base, cxl_seg_2.cl_named_pipes_base);
        */
    }
}
