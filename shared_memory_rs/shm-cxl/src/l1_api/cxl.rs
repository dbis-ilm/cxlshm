use crate::cxl_write;
use crate::l0_api::cxl_mutex::TournamentPetersonLock;
use crate::l0_api::cxl_primitives::CXLSharedState;
use crate::l0_api::cxl_primitives::Cacheline;
use crate::l0_api::cxl_primitives::cxl_read_cacheline;
use crate::l0_api::host::MACHINE_ID_INVALID;
use crate::l0_api::host::MAX_HOSTS;
use crate::l0_api::host::PeerMachineID;
use crate::l1_api::pipe::{Pipe,MAX_PIPES};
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
    pub fn from_shared_state(addr: *mut Cacheline) -> Self {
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

        let res = CXLSharedStateHeader::from_shared_state(addr_as_cl);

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
/// | [p] Named Pipes TODO:
/// |-------------------------------
/// | [l] Alloc
/// |-------------------------------
/// | < Free Space >
/// |-------------------------------
///
#[derive(Debug)]
pub struct PersistantDataStructs<'a> {
    base: *mut Cacheline,

    // Header
    header: CXLSharedStateHeader, // A snapshot of the header when this structure was created.

    // Global lock
    pub mutex: TournamentPetersonLock,

    // IPC specifics
    cl_ipc_base: *mut Cacheline,

    pub npl:TournamentPetersonLock,
    // Named pipes
    pub cl_named_pipes_base: *mut Cacheline,

    // Allocator specifcs
    // Tree for big allocations
    cl_alloc_tree: *mut Cacheline,
    pub alloc_tree: &'a mut [u8],

    // Pointer to where the actual allocatable memory is located.
    pub cl_free_space_start: *mut Cacheline,
}
impl<'a> PersistantDataStructs<'a> {
    /*
    pub fn init(base: *mut Cacheline, cxl_shm_size: usize) -> PersistantDataStructs<'a> {
        let mut next_cl = base;

        // First Element is the header
        let header = CXLSharedStateHeader::init(base, cxl_shm_size);
        next_cl = unsafe { next_cl.add(CXLSharedStateHeader::required_cxl_shared_state_size()) };

        // Second Element is the Global Lock
        let tpl = TournamentPetersonLock::init(next_cl, MAX_HOSTS);
        next_cl = unsafe { next_cl.add(TournamentPetersonLock::required_cxl_shared_state_size()) };

        // Third is the IPC state structure
        let ipc_start = next_cl;
        next_cl = unsafe { next_cl.add(1024) };

        // Fourth is the Allocator state
        let box_cxl_alloc = match CXLAlloc::create(next_cl, p.size, true, os_alloc) {
            Ok(v) => v,
            Err(e) => panic!("{:?}", e),
        };

        // Rest is free space

        PersistantDataStructs{
            base,
            header,
            mutex: tpl,
        }
    }
     */

    /// addr must be the base addr where CXL shared memory is mapped into this process address space.
    /// `force_rest` clears all persistent data strucutres.
    pub fn load(
        addr: *mut Cacheline,
        force_reset: bool,
        metasizes: &MetaSize,
    ) -> PersistantDataStructs<'a> {
        let header = CXLSharedStateHeader::init(addr, 256 << 30, MAX_HOSTS as PeerMachineID); // TODO should be param
        let mut next_cl =
            unsafe { addr.add(header.required_cxl_shared_state_cachelines()) };
        assert!(next_cl as usize % 64 == 0);

        // Init global lock
        let tpl = match force_reset {
            true => TournamentPetersonLock::init(next_cl, MAX_HOSTS),
            false => TournamentPetersonLock::from_cl_header(next_cl),
        };
        next_cl = unsafe { next_cl.add(tpl.required_cxl_shared_state_cachelines()) };
        assert!(next_cl as usize % 64 == 0);

        // Init alloc state
        let cl_alloc_tree = next_cl;
        let alloc_tree =
            unsafe { std::slice::from_raw_parts_mut(cl_alloc_tree as *mut u8, metasizes.trees) };
        if force_reset {
            debug!("Resetting trees...");
            // TODO this can be faster for sure
            for i in 0..metasizes.trees / 64 {
                cxl_write!((next_cl.add(i), 0));
            }
        }

        //
        next_cl = unsafe { next_cl.add(alloc_tree.len()) };
        assert!(next_cl as usize % 64 == 0);

        //let alloc_free_lists =unsafe { std::slice::from_raw_parts_mut(cl_alloc_free_lists as *mut u8, 1024) };
        // TODO init free lists

        // Init IPC state
        let cl_ipc_base = next_cl;
        let ipc_base = unsafe { std::slice::from_raw_parts_mut(cl_ipc_base as *mut u8,1024) }; //TODO 1024 fixed????

        //
        next_cl = unsafe { next_cl.add(ipc_base.len()) };
        assert!(next_cl as usize % 64 == 0);

        // Init named pipes lock
        let npl = match force_reset {
            true => TournamentPetersonLock::init(next_cl, MAX_HOSTS),
            false => TournamentPetersonLock::from_cl_header(next_cl),
        };
        next_cl = unsafe { next_cl.add(npl.required_cxl_shared_state_cachelines()) };
        assert!(next_cl as usize % 64 == 0);

        let cl_named_pipes_base = next_cl;
        
        let dummypipe=Pipe::default();
        let named_pipes_base = unsafe { std::slice::from_raw_parts_mut(cl_named_pipes_base as *mut u8, MAX_PIPES* dummypipe.required_cxl_shared_state_cachelines()*64) };
        
        next_cl = unsafe { next_cl.add(named_pipes_base.len()) };
        assert!(next_cl as usize % 64 == 0);

        let pds = PersistantDataStructs {
            base: addr,
            header,
            mutex: tpl,
            cl_alloc_tree,
            alloc_tree,
            npl,
            cl_ipc_base,
            cl_named_pipes_base,
            cl_free_space_start: next_cl,
        };

        debug!("<------------------------------------------->");
        debug!("[{:p}] CXL Shared Memory Content", addr);
        debug!("---------------------------------------------");
        debug!("MetaData Header");
        debug!(
            "[{:#x?}] -> {:#x?}",
            pds.base as usize - addr as usize,
            pds.header
        );
        debug!("---------------------------------------------");
        debug!("Locks");
        debug!(
            "[{:#x?}] N = {:?}",
            pds.mutex.state as usize - addr as usize,
            pds.mutex.hosts
        );
        debug!("---------------------------------------------");
        debug!("Alloc Trees");
        debug!(
            "[{:#x?}] -> {:p}",
            pds.cl_alloc_tree as usize - addr as usize,
            pds.alloc_tree
        );
        debug!("---------------------------------------------");
        debug!("IPC");
        debug!("[{:#x?}] -> 1024", pds.cl_ipc_base as usize - addr as usize,);
        debug!("---------------------------------------------");
        debug!("Free space start");
        debug!("[{:#x?}]", pds.cl_free_space_start as usize - addr as usize);
        debug!("<------------------------------------------->");

        pds
    }
}
