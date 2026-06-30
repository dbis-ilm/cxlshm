use crate::cxl_write_sync;
use crate::host::{MACHINE_ID_INVALID, MAX_HOSTS, PeerMachineID};
use crate::l0_api::cxl_primitives::Cacheline;
use crate::l0_api::cxl_primitives::cxl_read_cacheline_sync;
use crate::l1_api::barrier::{Barrier, set_barrier};
use crate::l1_api::cxl_allocs::bitmap::CXLBitMapAlloc;
use crate::l1_api::ipc::IpcEndpoint;
use crate::l1_api::mm_alloc_cxl::CXL_ALLOC_MIN_SIZE;
use crate::l1_api::pipe::NamedPipes;
use log::debug;
use std::mem::transmute;
use std::sync::{Arc, OnceLock};
use std::time::SystemTime;

static GLOBAL_OFFSET_BASE: OnceLock<u64> = OnceLock::new();
pub fn set_global_offset(offset_base: u64) {
    GLOBAL_OFFSET_BASE
        .set(offset_base)
        .expect("GLOBAL_OFFSET_BASE can be set only once");
}
pub fn cl_to_offset(cl: *mut Cacheline) -> u64 {
    (cl as u64 - GLOBAL_OFFSET_BASE.get().unwrap()) / 64
}
pub fn offset_to_cl(offset: u64) -> *mut Cacheline {
    unsafe { (*GLOBAL_OFFSET_BASE.get().unwrap() as *mut Cacheline).add(offset as usize) }
}

// ------------------------------------------------------
// CXL Shared Memory Data Structures
// ------------------------------------------------------

//
pub trait CXLSharedState {
    /// Returns amount of Cacheline are required for the static version
    /// 0 -> indicate that this struct cant be used as static variant
    fn required_cxl_shared_state_cachelines_static() -> usize;
    /// Returns how many Cachelines this structure requires when used with dynamic size
    fn required_cxl_shared_state_cachelines(&self) -> usize;
}

/// Header to describe persistent allocation state stored within CXL shared memory.
/// Using this struct will yield a copy which represents the state during intial read.
#[repr(C, align(64))]
#[derive(Debug)]
pub struct CXLSharedStateHeader {
    /// A magic number used to check if the persistent memory contains the allocator state
    magic: usize, // 1.. Check -> Fast success if valid else continue
    random: usize, // 2. Check -> roundtrip check to ensure we are only one trying to init
    magic_valid: usize, // 3. Check -> Signal set once the whole init is done. Others shall spin here?
    /// The unix timestamp when this structure was created
    init_timestamp: SystemTime,

    /// The size used when this structure was initliazed
    pub init_param_size: usize,
    ///Number of hosts used when this structire was created
    pub num_hosts: PeerMachineID,
}

impl CXLSharedStateHeader {
    /// Magic marking the meta frame.
    const MAGIC: usize = 0x_dead_beef;
    const MAGIC_2: usize = 0xCAFE_BABE;

    /// Check if the Header values are valid
    pub fn is_valid(&self) -> bool {
        self.magic == CXLSharedStateHeader::MAGIC
    }

    /// Transmute Cacheline into the CXLSharedStateHeader
    pub fn from_cl(addr: *mut Cacheline) -> Self {
        let cl = cxl_read_cacheline_sync(addr);
        unsafe { transmute::<Cacheline, CXLSharedStateHeader>(cl) }
    }

    /// addr must be the base addr where CXL shared memory is mapped into this process address space.
    /// `force_reset` clears all persistent data strucutres.
    pub fn init(
        addr_as_cl: *mut Cacheline,
        shared_memory_size: usize,
        num_hosts: PeerMachineID,
    ) -> CXLSharedStateHeader {
        assert_ne!(num_hosts, MACHINE_ID_INVALID);

        // TODO this needs to be way more sophisitcated!
        // When we read the line and determine it to be invalid we gotta make sure that its still that before we write?
        // Or we write and put something random in there, then read again -> still the same random thing then we can be
        // sure that we won the init?

        // Reset shared state to known inital state
        // TODO add SystemTime and init_param_size
        cxl_write_sync!(
            (addr_as_cl => [
                (0, CXLSharedStateHeader::MAGIC),
                (1, 1),
                (2, 2),
                (3, 3),
                (4, 4),
                (5, shared_memory_size),
                (6, num_hosts),
                (7, 7)
            ])
        );

        let res = CXLSharedStateHeader::from_cl(addr_as_cl);

        match res.is_valid() {
            false => panic!("CXL Header::load: Failed validity check"),
            true => res,
        }
    }
}

impl CXLSharedState for CXLSharedStateHeader {
    fn required_cxl_shared_state_cachelines_static() -> usize {
        1
    }
    fn required_cxl_shared_state_cachelines(&self) -> usize {
        CXLSharedStateHeader::required_cxl_shared_state_cachelines_static()
    }
}

///
/// PersistantDataStructs stored in CXL shared memory.
///
/// Layout:
///
/// |-------------------------------
/// | [0] Header
/// |-------------------------------
/// | [1] Barrier
/// |-------------------------------
/// | [m] IPC
/// |-------------------------------
/// | [p] lock + Named Pipes
/// |-------------------------------
/// | [l] lock + Alloc
/// |-------------------------------
/// | < Free Space > (Managed by Alloc)
/// |-------------------------------
///
#[derive(Debug)]
pub struct PersistantDataStructs {
    // Header
    base: *mut Cacheline,
    pub header: CXLSharedStateHeader, // A snapshot of the header when this structure was created.

    // Barrier
    cl_barrier: *mut Cacheline,

    // IPC
    cl_ipc: *mut Cacheline,
    pub ipc: IpcEndpoint,

    // Named pipes
    cl_named_pipes_base: *mut Cacheline,
    pub named_pipes: NamedPipes,

    // Allocator
    // Tree for big allocations
    // Owns all remaining memory
    cl_alloc: *mut Cacheline,
    pub alloc: Arc<CXLBitMapAlloc>,
}
impl PersistantDataStructs {
    pub fn print_state(&self) {
        debug!("<------------------------------------------->");
        debug!("[{:p}] CXL Shared Memory Content", self.base);

        debug!("---------------------------------------------");
        debug!("MetaData Header");
        debug!(
            "[{:#x?}] -> {:#x?}",
            self.base as usize - self.base as usize,
            self.header
        );

        debug!("---------------------------------------------");
        debug!("IPC");
        debug!(
            "[{:#x?}] -> {:?}",
            self.cl_ipc as usize - self.base as usize,
            self.ipc.required_cxl_shared_state_cachelines()
        );

        debug!("---------------------------------------------");
        debug!("Alloc");
        debug!(
            "[{:#x?}] -> {:?}",
            self.cl_alloc as usize - self.base as usize,
            self.alloc.required_cxl_shared_state_cachelines()
        );
        debug!(
            "Managed mem size: [{:#x?}]",
            self.alloc.get_owned_memory_size()
        );

        debug!("<------------------------------------------->");
    }

    pub fn init(base: *mut Cacheline, cxl_shm_size: usize) -> PersistantDataStructs {
        set_global_offset(base as u64);

        // First Element is the header
        let header = CXLSharedStateHeader::init(base, cxl_shm_size, MAX_HOSTS as u16);
        let mut next_cl = unsafe { base.add(header.required_cxl_shared_state_cachelines()) };

        // Barrier state structure
        let cl_barrier = next_cl;
        let barrier = Barrier::init(cl_barrier);
        next_cl = unsafe { next_cl.add(Barrier::required_cxl_shared_state_cachelines_static()) };
        set_barrier(barrier);

        // IPC state structure
        let cl_ipc = next_cl;
        let ipc = IpcEndpoint::init(cl_ipc, header.num_hosts);
        next_cl = unsafe { next_cl.add(ipc.required_cxl_shared_state_cachelines()) };

        // Named pipes stuff
        let cl_named_pipes_base = next_cl;
        let named_pipes = NamedPipes::init(cl_named_pipes_base);
        next_cl = unsafe { next_cl.add(named_pipes.required_cxl_shared_state_cachelines()) };

        // Last is the Allocator
        //next_cl = unsafe{next_cl.add(next_cl.align_offset(CXL_ALLOC_MIN_SIZE))};

        let mut remaining_space = (cxl_shm_size - (next_cl as usize - base as usize)) * 8;
        //println!("ALLOC_MIN_SIZE {CXL_ALLOC_MIN_SIZE}");
        //println!("before remaining_space {remaining_space}");
        //remaining_space -= remaining_space % CXL_ALLOC_MIN_SIZE;
        //println!(" after remaining_space {remaining_space}");

        let cl_alloc = next_cl;
        //let alloc = CXLAlloc::init(cl_alloc, remaining_space, os_alloc);
        let alloc = CXLBitMapAlloc::try_new(
            cl_alloc,
            CXL_ALLOC_MIN_SIZE,
            remaining_space,
            header.num_hosts as usize,
        )
        .unwrap();

        PersistantDataStructs {
            base,
            header,
            cl_barrier,
            cl_ipc,
            ipc,
            named_pipes,
            cl_named_pipes_base,
            alloc: Arc::new(alloc),
            cl_alloc,
        }
    }

    ///
    pub fn from_cl(base: *mut Cacheline) -> PersistantDataStructs {
        set_global_offset(base as u64);

        let header = CXLSharedStateHeader::from_cl(base);
        let mut next_cl = unsafe { base.add(header.required_cxl_shared_state_cachelines()) };

        // Barrier state structure
        let cl_barrier = next_cl;
        let barrier = Barrier::from_cl(cl_barrier);
        next_cl = unsafe { next_cl.add(Barrier::required_cxl_shared_state_cachelines_static()) };
        set_barrier(barrier);

        // IPC state
        let cl_ipc = next_cl;
        let ipc = IpcEndpoint::from_cl(cl_ipc);
        next_cl = unsafe { next_cl.add(ipc.required_cxl_shared_state_cachelines()) };

        // Named pipes stuff
        let cl_named_pipes_base = next_cl;
        let named_pipes = NamedPipes::from_cl(cl_named_pipes_base);
        next_cl = unsafe { next_cl.add(named_pipes.required_cxl_shared_state_cachelines()) };

        // alloc state
        let cl_alloc = next_cl;
        let alloc = CXLBitMapAlloc::from_cl(cl_alloc);

        PersistantDataStructs {
            base,
            header,
            cl_barrier,
            cl_ipc,
            ipc,
            named_pipes,
            cl_named_pipes_base,
            alloc: Arc::new(alloc),
            cl_alloc,
        }
    }
}

#[cfg(test)]
mod test {
    use crate::host::set_machine_id;
    use crate::cxl::PersistantDataStructs;

    #[test]
    fn base() {
        set_machine_id(1);

        let (dev, size) = crate::utils::open_test_cxl_dev();

        let pds = PersistantDataStructs::init(dev, size);
        println!("{pds:?}");

        let pds2 = PersistantDataStructs::from_cl(dev);
        println!("{pds2:?}");

        assert_eq!(pds.base, pds2.base);
        // TODO assert all equal!
    }
}
