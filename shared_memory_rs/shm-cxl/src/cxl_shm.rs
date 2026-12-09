use crate::allocator::MemOptions;
use crate::allocator::alloc::MemManager;
use crate::com::ComOptions;
use crate::com::opts::ComManager;
use crate::core::host::{LEADER_ID, MACHINE_ID_INVALID, MAX_HOSTS, PeerMachineID};
use crate::core::{Cacheline, SegmentOffset, cxl_read_cacheline_sync};
use crate::cxl::Ctx;
use crate::cxl_obj::{CXLConstantSizedObject, CXLObject};
use crate::cxl_write_sync;
use crate::mutex::{CXLMutexGuarded, CXLMutexImpl, MutexOptions};
#[cfg(feature = "metric-timer")]
use crate::utils::timestamps::SpinCounter;
use std::mem::transmute;
use std::time::{SystemTime, UNIX_EPOCH};

// ------------------------------------------------------
// Environment variables
// ------------------------------------------------------

pub const ENV_VAR_MMAP_SIZE: &str = "CXL_MAPSIZE";
pub const ENV_VAR_MMAP_OFFSET: &str = "CXL_MAPOFFSET";
pub const ENV_VAR_USE_LOCAL_DRAM: &str = "CXL_SHM_USE_LOCAL_DRAM";
pub const ENV_VAR_NUM_HOSTS: &str = "CXL_SHM_NUM_HOSTS";

// ------------------------------------------------------
// CXL Shared State Header
// ------------------------------------------------------

/// Header to describe persistent allocation state stored within CXL shared memory.
/// Using this struct will yield a copy which represents the state during intial read.
#[derive(Debug, Clone, Copy)]
#[repr(C, align(64))]
pub struct CXLSharedStateHeader {
    /// A magic number used to check if the persistent memory contains the allocator state
    magic: u64,
    /// could be the id of the machine that currently tries to init or did the init?
    random: u64,
    /// Marker for successfull init
    magic_valid: u64,
    /// The size used when this structure was initliazed
    pub init_param_size: u64,
    ///Number of hosts used when this structire was created
    pub num_hosts: u64,
    /// The unix timestamp when this structure was created
    pub init_timestamp: u128,
}

impl CXLSharedStateHeader {
    /// Atm we cant implement CXLObject or the Config variant for this object.
    pub const SIZE_CL: usize = 1;

    /// Magic marking the meta frame.
    const MAGIC: u64 = 0x_dead_beef;
    const MAGIC_2: u64 = 0xCAFE_BABE;

    /// Check if the Header values are valid
    pub fn is_valid(&self) -> bool {
        self.magic == CXLSharedStateHeader::MAGIC
    }
    /// Check if the init has been finished
    pub fn is_init_finished(&self) -> bool {
        self.magic_valid == CXLSharedStateHeader::MAGIC_2
    }
    pub fn set_finished(base_cl: *mut Cacheline) {
        cxl_write_sync!((base_cl, 2, CXLSharedStateHeader::MAGIC_2));
    }

    /// Treats `base_cl` as the base addr where CXL shared memory structures are located
    pub fn init(base_cl: *mut Cacheline, ctx: &Ctx) -> CXLSharedStateHeader {
        assert_ne!(ctx.num_hosts() as PeerMachineID, MACHINE_ID_INVALID);

        // TODO this needs to be way more sophisitcated!
        // When we read the line and determine it to be invalid we gotta make sure that its still that before we write?
        // Or we write and put something random in there, then read again -> still the same random thing then we can be
        // sure that we won the init?

        // Reset shared state to known inital state
        let t = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();

        cxl_write_sync!(
            (base_cl => [
                (0, CXLSharedStateHeader::MAGIC),
                (1, LEADER_ID), // ID of the machine that runs the init.
                (2, 0), // Magic2
                (3, ctx.config.size),
                (4, ctx.num_hosts()),
                (5, t.as_secs()), // tv_sec
                (6, t.subsec_nanos()), // tv_nsec
                (7, 7) // TODO use this as a version information?
            ])
        );

        let cl = cxl_read_cacheline_sync(base_cl);
        let header = unsafe { transmute::<Cacheline, CXLSharedStateHeader>(cl) };
        match header.is_valid() {
            false => panic!("CXL Header::load: Failed validity check"),
            true => header,
        }
    }

    /// Transmute Cacheline into the CXLSharedStateHeader
    /// Blocks until init has been finished.
    pub fn blocking_from_cl_sync(base_cl: *mut Cacheline) -> Self {
        #[cfg(feature = "metric-timer")]
        let mut spins = SpinCounter::new();
        loop {
            let cl = cxl_read_cacheline_sync(base_cl);
            let header = unsafe { transmute::<Cacheline, CXLSharedStateHeader>(cl) };
            if !header.is_valid() {
                panic!("Invalid header MAGIC");
            }
            if header.is_init_finished() {
                return header;
            }
            #[cfg(feature = "metric-timer")]
            spins.wait();
        }
    }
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
    // -- General options

    // How many hosts are expected to join
    pub num_hosts: usize,

    // Instead of using the base_cl as the offset we use 0 when enabled
    pub use_offset_zero: bool,

    // Size of the complete segment in bytes. Will also contain all control structures and metadata.
    pub size: usize,

    // If set the segment creation will skip init_n_host_id function
    pub preferred_machine_id: PeerMachineID,

    // -- Actual objects

    // Global Lock options
    pub mutex: MutexOptions,

    // Communication (Barrier, Mutex, IPC, Pipes, MPI functions?)
    pub com: ComOptions,

    // Memory Management (Allocation)
    pub mem: MemOptions,
}
impl SharedMemSegmentOptions {
    /// Default options contain:
    /// Com:
    ///     Barrier
    ///     Lock
    /// Mem:
    ///     None
    pub fn default() -> Self {
        let num_hosts = std::env::var(ENV_VAR_NUM_HOSTS)
            .unwrap_or(MAX_HOSTS.to_string())
            .parse::<usize>()
            .unwrap();
        SharedMemSegmentOptions {
            com: ComOptions::default(),
            mem: MemOptions::default(),
            mutex: MutexOptions::default(),
            use_offset_zero: false,
            num_hosts,
            size: 0,
            preferred_machine_id: MACHINE_ID_INVALID,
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
    pub fn with_size(mut self, size: usize) -> Self {
        self.size = size;
        self
    }
    pub fn with_preferred_machine_id(mut self, id: PeerMachineID) -> Self {
        self.preferred_machine_id = id;
        self
    }

    // Check if current config makes sense
    pub fn sanity_check(&self) {
        let mut errors = Vec::new();
        if self.num_hosts == 0 {
            errors.push("num_hosts == 0 but shouldnt be");
        }
        if self.size == 0 {
            errors.push("size == 0 but shouldnt be");
        }
        assert!(
            errors.is_empty(),
            "invalid SharedMemSegmentOptions: {}",
            errors.join("; ")
        );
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

impl CXLConstantSizedObject for CXLSharedMemSegment {
    fn required_cachelines(ctx: &Ctx) -> usize {
        // Global mutex + ComManager + MemManager
        CXLMutexImpl::required_cachelines(ctx)
            + ComManager::required_cachelines(ctx)
            + MemManager::required_cachelines(ctx)
    }

    /// Need to override the default impl because the header works a bit different than all sub objects
    /// We dont store the actual object size in the header itself.
    fn cxl_sized_obj_get_size_cl(&self) -> usize {
        1 + CXLSharedMemSegment::required_cachelines(&self.context)
    }
}

impl CXLSharedMemSegment {
    const MAGIC: u64 = 0x_1010;

    pub fn init(base_cl: *mut Cacheline, ctx: &Ctx) -> Self {
        // First Element is the header
        let header_cl = base_cl;
        let header = CXLSharedStateHeader::init(header_cl, &ctx);
        let mut next_cl = unsafe { base_cl.add(CXLSharedStateHeader::SIZE_CL) };

        // Init global lock
        let global_lock = CXLMutexImpl::init(next_cl, &ctx);
        next_cl = global_lock.next_cl();

        // Init com
        let com = ComManager::init(next_cl, &ctx);
        next_cl = com.next_cl();

        // Init mem
        let mem = MemManager::init(next_cl, &ctx);

        // Mark as cxl shared state header as correctly initialized
        CXLSharedStateHeader::set_finished(header_cl);

        CXLSharedMemSegment {
            base_cl,
            context: ctx.clone(),
            header,
            com,
            mem,
            lock: global_lock,
        }
    }

    pub fn from_cl(base_cl: *mut Cacheline, ctx: &Ctx) -> Self {
        // this is still race condition prone...
        std::thread::sleep(std::time::Duration::from_millis(50));

        let header = CXLSharedStateHeader::blocking_from_cl_sync(base_cl);
        assert_eq!(
            ctx.config.size as u64, header.init_param_size,
            "config.size ({}) != CXLSharedStateHeader::blocking_from_cl_sync({base_cl:p}).size ({}).",
            ctx.config.size, header.init_param_size
        );
        assert_eq!(
            ctx.config.num_hosts as u64, header.num_hosts,
            "config.num_hosts ({}) != CXLSharedStateHeader::blocking_from_cl_sync({base_cl:p}).num_hosts ({}).",
            ctx.config.num_hosts, header.num_hosts
        );
        let mut next_cl = unsafe { base_cl.add(CXLSharedStateHeader::SIZE_CL) };

        // Init global lock
        let global_lock = CXLMutexImpl::from_cl(next_cl, &ctx);
        next_cl = global_lock.next_cl();

        // Init com
        let com = ComManager::from_cl(next_cl, &ctx);
        next_cl = com.next_cl();

        // Init mem
        let mem = MemManager::from_cl(next_cl, &ctx);

        CXLSharedMemSegment {
            base_cl,
            context: ctx.clone(),
            header,
            com,
            mem,
            lock: global_lock,
        }
    }

    /// Thread local ID
    pub fn id(&self) -> usize {
        self.context.id()
    }

    pub fn idx(&self) -> usize {
        self.context.idx()
    }

    /// Checks if this Thread local ID is equal to the leader ID
    pub fn is_leader(&self) -> bool {
        self.id() == LEADER_ID
    }

    /// How many hosts are activly participating here
    pub fn num_hosts(&self) -> usize {
        self.context.config.num_hosts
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

    pub fn static_metadata_cachelines(ctx: &Ctx) -> usize {
        CXLSharedStateHeader::SIZE_CL
                + CXLMutexImpl::required_cachelines(ctx)
                + ComManager::required_cachelines(ctx)
    }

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

impl CXLObject for CXLSharedMemSegment {
    fn obj_type_id() -> u64 {
        CXLSharedMemSegment::MAGIC
    }

    fn base_cl(&self) -> *mut Cacheline {
        self.base_cl
    }
}

#[cfg(test)]
mod test {
    use crate::core::host::{LEADER_ID, PeerID};
    use crate::cxl::{Ctx, RuntimeContext};
    use crate::cxl_obj::CXLConstantSizedObject;
    use crate::cxl_shm::{CXLSharedMemSegment, SharedMemSegmentOptions};
    use crate::utils::open_test_ram_dev;

    #[test]
    fn base() {
        // Segment options
        let options = SharedMemSegmentOptions::default()
            .with_size(1 << 24)
            .with_hosts(2);
        let (base_cl, _) = open_test_ram_dev(&options);

        // Create the segment as the leader
        let rt = RuntimeContext::new(options, 0, PeerID::from_machine_id(LEADER_ID as u16));
        let ctx = Ctx::new(rt);
        let cxl_seg = CXLSharedMemSegment::init(base_cl, &ctx);

        // Recreate the segment as another host
        let rt_2 = RuntimeContext::new(options, 0, PeerID::from_machine_id(LEADER_ID as u16 + 1));
        let ctx_2 = Ctx::new(rt_2);
        let cxl_seg_2 = CXLSharedMemSegment::from_cl(base_cl, &ctx_2);

        assert_eq!(cxl_seg.base_cl, cxl_seg_2.base_cl);
        assert_eq!(cxl_seg.next_cl(), cxl_seg_2.next_cl());
        //assert_eq!(cxl_seg.header, cxl_seg_2.header);
        //assert_eq!(cxl_seg.cl_barrier, cxl_seg_2.cl_barrier);
        //assert_eq!(cxl_seg.cl_ipc, cxl_seg_2.cl_ipc);
        //assert_eq!(cxl_seg.cl_named_pipes_base, cxl_seg_2.cl_named_pipes_base);
    }
}
