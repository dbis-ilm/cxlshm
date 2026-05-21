use crate::cxl_write;
use crate::l0_api::cxl_mutex::TournamentPetersonLock;
use crate::l0_api::cxl_primitives::CXLSharedState;
use crate::l0_api::cxl_primitives::Cacheline;
use crate::l0_api::cxl_primitives::cl_set_zero;
use crate::l0_api::cxl_primitives::cxl_read_cacheline;
use crate::l0_api::host::MACHINE_ID_INVALID;
use crate::l0_api::host::MAX_HOSTS;
use crate::l0_api::host::PeerMachineID;
use crate::l1_api::ipc::IpcEndpoint;
use crate::l1_api::mm_alloc_cxl_llfree::CXLAlloc;
use allocator_api2::alloc::Allocator;
use llfree::MetaSize;
use log::debug;
use std::mem::transmute;
use std::time::SystemTime;

// ------------------------------------------------------
// CXL Shared Memory Data Structures
// ------------------------------------------------------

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
        let cl = cxl_read_cacheline(addr);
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
        cxl_write!(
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
    fn required_cxl_shared_state_cachelines(&self) -> usize {
        1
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
/// | [n] Global Lock
/// |-------------------------------
/// | [m] IPC
/// |-------------------------------
/// | [l] Alloc
/// |-------------------------------
/// | < Free Space >
/// |-------------------------------
///
#[derive(Debug)]
pub struct PersistantDataStructs<'a> {
    // Header
    base: *mut Cacheline,
    pub header: CXLSharedStateHeader, // A snapshot of the header when this structure was created.

    // Global lock
    cl_mutex_base: *mut Cacheline,
    pub mutex: TournamentPetersonLock,

    // IPC specifics
    cl_ipc_base: *mut Cacheline,
    pub ipc: IpcEndpoint,

    // Allocator specifcs
    // Tree for big allocations
    cl_alloc_tree: *mut Cacheline,
    pub alloc: Box<CXLAlloc<'a>>,
    // Pointer to where the actual allocatable memory is located.
    pub cl_free_space_start: *mut Cacheline,
}
impl<'a> PersistantDataStructs<'a> {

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
        debug!("Global lock");
        debug!(
            "[{:#x?}] N = {:?} -> {:?}",
            self.mutex.state as usize - self.base as usize,
            self.mutex.hosts,
            self.mutex.required_cxl_shared_state_cachelines()
        );

        debug!("---------------------------------------------");
        debug!("IPC");
        debug!(
            "[{:#x?}] -> {:?}",
            self.cl_ipc_base as usize - self.base as usize,
            self.ipc.required_cxl_shared_state_cachelines()
        );

        debug!("---------------------------------------------");
        debug!("Alloc");
        debug!(
            "Tress: [{:#x?}]",
            self.cl_alloc_tree as usize - self.base as usize
        );
        debug!("Free space start: [{:#x?}]", self.cl_free_space_start as usize - self.base as usize);

        debug!("<------------------------------------------->");
    }

    pub fn init(
        base: *mut Cacheline,
        cxl_shm_size: usize,
        os_alloc: impl Allocator,
    ) -> PersistantDataStructs<'a> {
        let mut next_cl = base;

        // First Element is the header
        let header = CXLSharedStateHeader::init(base, cxl_shm_size, MAX_HOSTS as u16);
        next_cl = unsafe { next_cl.add(header.required_cxl_shared_state_cachelines()) };
        let cl_mutex_base = next_cl;

        // Second Element is the Global Lock
        let tpl = TournamentPetersonLock::init(next_cl, MAX_HOSTS);
        next_cl = unsafe { next_cl.add(tpl.required_cxl_shared_state_cachelines()) };

        // Third is the IPC state structure
        let ipc = IpcEndpoint::init(next_cl, MAX_HOSTS as u16);
        next_cl = unsafe { next_cl.add(ipc.required_cxl_shared_state_cachelines()) };

        // Last is the Allocator state and free space
        let free_space = (cxl_shm_size - (next_cl as usize - base as usize)) * 8;
        let alloc = match CXLAlloc::create(next_cl, free_space, Box::new(tpl), os_alloc) {
            Ok(v) => v,
            Err(e) => panic!("{:?}", e),
        };
        next_cl = unsafe {
            next_cl.add(alloc.req)
        }

        PersistantDataStructs {
            base,
            header,
            alloc,
            mutex: tpl,
        }
    }

    /// addr must be the base addr where CXL shared memory is mapped into this process address space.
    /// `force_rest` clears all persistent data strucutres.
    pub fn form_cl(
        addr: *mut Cacheline,
        metasizes: &MetaSize,
    ) -> PersistantDataStructs<'a> {
        let header = CXLSharedStateHeader::init(addr, 256 << 30, MAX_HOSTS as PeerMachineID); // TODO should be param
        let mut next_cl = unsafe { addr.add(header.required_cxl_shared_state_cachelines()) };

        // Init global lock
        let tpl = TournamentPetersonLock::from_cl_header(next_cl);
        next_cl = unsafe { next_cl.add(tpl.required_cxl_shared_state_cachelines()) };

        // Init IPC state
        let cl_ipc_base = next_cl;
        let ipc = IpcEndpoint::init(cl_ipc_base, MAX_HOSTS as PeerMachineID);
        next_cl = unsafe { next_cl.add(ipc.required_cxl_shared_state_cachelines()) };

        // Init alloc state
        let cl_alloc_tree = next_cl;
        let alloc_tree =
            unsafe { std::slice::from_raw_parts_mut(cl_alloc_tree as *mut u8, metasizes.trees) };
        debug!("Resetting trees shared state...");
        for i in 0..metasizes.trees / 64 {
            cl_set_zero(unsafe { next_cl.add(i) });
        }
        next_cl = unsafe { next_cl.add(alloc_tree.len()) };

        PersistantDataStructs {
            base: addr,
            header,
            mutex: tpl,
            cl_alloc_tree,
            alloc_tree,
            cl_ipc_base,
            ipc,
            cl_free_space_start: next_cl,
        }
    }
}

#[cfg(test)]
mod test {
    use crate::l1_api::{cxl::PersistantDataStructs, mm_alloc_os::OSAlloc};

    #[test]
    fn base() {
         let (dev, size) = crate::utils::open_test_cxl_dev();

         let os_alloc = OSAlloc::create();

         PersistantDataStructs::init(dev, size, os_alloc);
    }
}
