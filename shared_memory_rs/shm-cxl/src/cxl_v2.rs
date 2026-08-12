use crate::core::Cacheline;
use crate::core::allocator::MemOptions;
use crate::core::allocator::opts::MemManager;
use crate::core::com::ComOptions;
use crate::core::com::opts::ComManager;
use crate::core::host::PeerID;
use crate::core::utils::ShmOffset;
use crate::cxl::CXLSharedState;
use crate::cxl::CXLSharedStateHeader;
use crate::utils::init_n_host_ids;

// ------------------------------------------------------
// Context for an instance of a CXLSharedMemory context
// ------------------------------------------------------

#[derive(Debug, Copy, Clone)]
pub struct Context {
    pub num_hosts: usize,
    //wait_timeout:
    pub mem_offset: ShmOffset,
    pub machine_id: PeerID,
}

impl Context {
    pub fn default() -> Self {
        Context {
            num_hosts: 1,
            mem_offset: 0,
            machine_id: PeerID::from_machine_id(1),
        }
    }
    pub fn with_hosts(hosts: usize) -> Self {
        Context {
            num_hosts: hosts,
            mem_offset: 0,
            machine_id: PeerID::from_machine_id(u16::MAX),
        }
    }
    #[inline]
    pub fn cl_to_offset(&self, cl: *mut Cacheline) -> ShmOffset {
        (cl as u64 - self.mem_offset) / 64
    }
    #[inline]
    pub fn offset_to_cl(&self, offset: ShmOffset) -> *mut Cacheline {
        unsafe { (self.mem_offset as *mut Cacheline).add(offset as usize) }
    }
}

// ------------------------------------------------------
// SharedMemContxtOptions
// ------------------------------------------------------

#[derive(Debug, Clone, Copy)]
pub struct SharedMemSegmentOptions {
    pub com: ComOptions,
    pub mem: MemOptions,

    //
    pub recover_magic: u64,
}
impl SharedMemSegmentOptions {
    pub fn default() -> Self {
        SharedMemSegmentOptions {
            com: ComOptions::default(),
            mem: MemOptions::default(),
            recover_magic: u64::MAX,
        }
    }
    /// Instead of calling init oder from_cl we try to recover our state after a crash
    pub fn recover(magic: u64) -> Self {
        let mut cfg = SharedMemSegmentOptions::default();
        cfg.recover_magic = magic;
        cfg
    }
    /// Default but without any mem related capabilities
    pub fn default_ipc_only() -> Self {
        SharedMemSegmentOptions {
            com: ComOptions::default(),
            mem: MemOptions::with_no_mem(),
            recover_magic: u64::MAX,
        }
    }
    pub fn with_com_opts(mut self, com_opts: ComOptions) -> Self {
        self.com = com_opts;
        self
    }
    pub fn with_mem_opts(mut self, mem_opts: MemOptions) -> Self {
        self.mem = mem_opts;
        self
    }
}

// ------------------------------------------------------
// CXLSharedMemContext
// ------------------------------------------------------

///
pub struct CXLSharedMemSegment {
    // Start address of this context
    pub base_cl: *mut Cacheline,

    // The configuration of this context
    pub context: Context,
    pub config: SharedMemSegmentOptions,

    pub header: CXLSharedStateHeader,

    //
    pub com: ComManager,
    //
    pub mem: Option<MemManager>,
}

///
pub fn create_shared_memory_segment(
    base_cl: *mut Cacheline,
    size: usize,
    context: Context,
    options: SharedMemSegmentOptions,
) -> CXLSharedMemSegment {
    //. Check if structs already present
    //      Check if they match what we expect
    // If not
    //  ->  init_host_ids
    //  -> Host1 -> Create shared state
    //  -> !Host1 -> Wait for init
    //

    // TODO implement recovery path

    let this_machine_id = init_n_host_ids(base_cl, context.num_hosts as u16, Some(5000));

    // Next is com followed by mem
    let (header, com) = if this_machine_id == 1 {
        // First Element is the header
        let header_cl = base_cl;
        let header = CXLSharedStateHeader::init(header_cl, size, context.num_hosts as u16);
        let mut next_cl = unsafe { header_cl.add(header.required_cxl_shared_state_cachelines()) };

        // Init com
        let com = ComManager::init(next_cl, options.com, &context);

        // Init mem + Update next cl
        //let mem = MemManager::init(next_cl, options)

        // Mark as cxl shared state header as correctly initialized
        CXLSharedStateHeader::set_finished(header_cl);

        (header, com)
    } else {
        let header = CXLSharedStateHeader::blocking_from_cl_sync(base_cl);
        let mut next_cl = unsafe { base_cl.add(header.required_cxl_shared_state_cachelines()) };

        // Doenst work yet without this timeout
        std::thread::sleep(std::time::Duration::from_millis(50));
        let com = ComManager::from_cl_sync(next_cl, options.com, &context).unwrap();

        // Init mem + Update next cl
        // Update next cl? Or let the from_cl find the offsets?

        (header, com)
    };

    let ctx = CXLSharedMemSegment {
        base_cl,
        context,
        config: options,
        header,
        com,
        mem: None,
    };

    ctx.com.barrier.wait_for_all(&ctx.context);

    ctx
}

impl CXLSharedMemSegment {
    /// Thread local ID
    pub fn id(&self) -> u16 {
        self.context.machine_id.machine_id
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
        self.header.required_cxl_shared_state_cachelines()
            + self.com.required_cxl_shared_state_cachelines()
        //+ match self.mem {
        //    Some(m) => m.required_cxl_shared_state_cachelines(),
        //    None => 0,
        //}
    }
    fn get_cxl_type_id() -> u64 {
        0x1981
    }
}
