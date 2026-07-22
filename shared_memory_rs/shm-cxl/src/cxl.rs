use crate::core::com::{ipc::IpcEndpoint, pipe::NamedPipes};
use crate::core::{Cacheline, cxl_read_cacheline_sync};
use crate::cxl_write_sync;
use crate::core::host::{MACHINE_ID_INVALID, MAX_HOSTS, PeerMachineID};
use crate::core::allocator::bitmap::CXLBitMapAlloc;
use crate::core::allocator::CXL_ALLOC_MIN_SIZE;
use crate::mpi::barrier::{CXLBarrier, set_barrier};
use log::debug;
use std::mem::transmute;
use std::sync::{Arc, OnceLock};
use std::time::SystemTime;


// ---------------------------------------------------------------------
// Global offset is used to determine correct pointers from CXL offsets
// ---------------------------------------------------------------------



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


/// A trait that enables CXL functionality for shared data structures
/// Implementing it allows using cxl_typed_* functions to have
/// ref counter behaviour.
pub trait CXLSharedState {
    /// Returns amount of Cacheline are required for the static version
    /// 0 -> indicate that this struct cant be used as static variant
    fn required_cxl_shared_state_cachelines_static() -> usize;
    /// Returns how many Cachelines this structure requires when used with dynamic size
    fn required_cxl_shared_state_cachelines(&self) -> usize;
    /// A unique ID to identify the type
    fn get_cxl_type_id() -> u64;
}

const TYPE_ID_IDX: usize = 0;
const REF_COUNTER_IDX: usize = 1;

pub const CUSTOM_FIELD_IDX_START: usize = 2;
pub const CUSTOM_FIELD_IDX_END: usize = 7;

/// Creates the allocation metadata for a newly created data structure.
/// Allows
/// Requires external locking.
pub fn cxl_typed_new_sync_with_builder<S: CXLSharedState>(
    base_cl: *mut Cacheline,
    build: impl FnOnce() -> S,
) -> S {
    cxl_write_sync!((base_cl => [
        (TYPE_ID_IDX, S::get_cxl_type_id()),
        (REF_COUNTER_IDX, 1)
    ]));
    build()
}

/// Creates the allocation metadata for a newly created data structure.
/// Requires external locking.
pub fn cxl_typed_new_sync<S: CXLSharedState>(
    base_cl: *mut Cacheline,
) {
    cxl_write_sync!((base_cl => [
        (TYPE_ID_IDX, S::get_cxl_type_id()),
        (REF_COUNTER_IDX, 1)
    ]));
}

///Increments the reference counter resident in shared memory.
/// `build` allows using the unused fields in the `base_cl`.
/// Requires external locking.
pub fn cxl_typed_from_cl_sync<S: CXLSharedState>(
    base_cl: *mut Cacheline,
    build: impl FnOnce(Cacheline) -> S,
) -> Option<S> {
    let meta = cxl_read_cacheline_sync(base_cl);
    if meta.d[TYPE_ID_IDX] != S::get_cxl_type_id() {
        log::error!(
            "cxl type mismatch: expected {}, found {}",
            S::get_cxl_type_id(),
            meta.d[TYPE_ID_IDX]
        );
        return None;
    }
    cxl_write_sync!((base_cl, REF_COUNTER_IDX, meta.d[REF_COUNTER_IDX] + 1));
    Some(build(meta))
}

///A ref counter implementation
pub fn cxl_typed_drop_guard<S: CXLSharedState>(base_cl: *mut Cacheline) -> bool {
    let meta = cxl_read_cacheline_sync(base_cl);
    if meta.d[1] > 1 {
        cxl_write_sync!((base_cl, 1, meta.d[1] - 1));
        false
    } else {
        true
    }
}


// ------------------------------------------------------
// CXL Shared State Header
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
    fn get_cxl_type_id() -> u64 {
        CXLSharedStateHeader::MAGIC as u64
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

    ///
    pub fn init(base: *mut Cacheline, cxl_shm_size: usize) -> PersistantDataStructs {
        set_global_offset(base as u64);

        // First Element is the header
        let header = CXLSharedStateHeader::init(base, cxl_shm_size, MAX_HOSTS as u16);
        let mut next_cl = unsafe { base.add(header.required_cxl_shared_state_cachelines()) };

        // Barrier state structure
        let cl_barrier = next_cl;
        let barrier = CXLBarrier::init(cl_barrier);
        next_cl = unsafe { next_cl.add(CXLBarrier::required_cxl_shared_state_cachelines_static()) };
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

        let remaining_space = (cxl_shm_size - (next_cl as usize - base as usize)) * 8;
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
    pub fn from_cl_sync(base: *mut Cacheline) -> PersistantDataStructs {
        set_global_offset(base as u64);

        let header = CXLSharedStateHeader::from_cl(base);
        let mut next_cl = unsafe { base.add(header.required_cxl_shared_state_cachelines()) };

        // Barrier state structure
        let cl_barrier = next_cl;
        let barrier = CXLBarrier::from_cl(cl_barrier).unwrap();
        next_cl = unsafe { next_cl.add(CXLBarrier::required_cxl_shared_state_cachelines_static()) };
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

// +++++++

/// Offset type — relative to the start of the mmap'd region.
/// Offset 0 == the AllocatorState header itself.
/// u64::MAX == NULL (unset).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShmOffset(pub u64);

impl ShmOffset {
    pub const NULL: ShmOffset = ShmOffset(u64::MAX);

    pub fn is_null(self) -> bool {
        self == Self::NULL
    }
}

/// shm_obj_t equivalent — a typed offset + byte length pair.
/// Upper layer interprets what lives at that offset.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ShmObj {
    pub v: ShmOffset,
}

impl ShmObj {
    pub const EMPTY: ShmObj = ShmObj { v: ShmOffset::NULL };

    pub fn is_set(self) -> bool {
        !self.v.is_null()
    }
}

/// Magic value written at offset 0 to mark an initialized region.
/// Choose something distinctive — 0xCXL + version byte.
pub const ALLOCATOR_MAGIC: u32 = 0xCE110001;

/// The header that lives at byte offset 0 of the mmap'd DAX region.
///
/// IMPORTANT: No _Atomic fields. On CXL 2.0 without cache coherency,
/// Rust/C atomics give you CPU-local ordering only. Visibility across
/// hosts requires explicit CLWB+SFENCE or non-temporal stores.
/// Callers are responsible for flush/fence around any field they write.
///
/// Layout must stay ABI-stable across hosts — both must agree on this
/// exact struct. repr(C) + explicit padding if needed.
#[repr(C)]
pub struct AllocatorHeader {
    /// Written last during init, checked first on attach.
    /// Plain u32 — caller must CLWB+SFENCE after writing, LFENCE before reading.
    pub magic: u32,

    pub _pad0: u32, // align created to 8 bytes

    /// Unix timestamp of region creation (informational).
    pub created: i64, // time_t = i64 on 64-bit Linux

    /// Total size of the DAX device as seen at creation time.
    pub creation_size_bytes: u64,

    /// Bytes currently allocated (maintained by allocator).
    pub used_bytes: u64,

    /// Soft cap — allocator refuses to go beyond this.
    pub max_bytes: u64,

    // --- v2 fields ---
    /// Offset to the first bitvec page (from region start).
    pub start_bitvec: ShmOffset,

    /// Number of consecutive bitvec pages.
    pub bitvec_pages: u32,

    pub _pad1: u32,

    /// Offset to start of allocatable memory (after header + bitvec).
    pub start_mem: ShmOffset,

    /// Lifetime allocation counter — informational / debug only.
    /// Not safe for cross-host synchronization without explicit flush.
    pub lifetime_allocations: u64,

    /// Monotonically increasing ID for objects allocated in this region.
    pub shm_id_counter: u64,

    /// Up to 5 "root pointers" — upper layer registers its top-level
    /// data structures here so any attaching host can find them.
    pub user_data: [ShmObj; 5],
}

impl AllocatorHeader {
    /// Minimum region size needed to hold just the header.
    pub const MIN_SIZE: usize = std::mem::size_of::<AllocatorHeader>();

    /// Check if this header looks valid.
    pub fn is_initialized(&self) -> bool {
        self.magic == ALLOCATOR_MAGIC
    }
}

// Sanity check at compile time — if you add fields and forget padding
// this will catch layout surprises between C and Rust builds.
const _: () = {
    assert!(std::mem::align_of::<AllocatorHeader>() == 8);
    // Add size assertions here if you pin the C struct size:
    // assert!(std::mem::size_of::<AllocatorHeader>() == 128);
};

//++++++++

#[cfg(test)]
mod test {
    use crate::cxl::PersistantDataStructs;
    use crate::core::host::set_machine_id;

    #[test]
    fn base() {
        set_machine_id(1);

        let (dev, size) = crate::utils::open_test_cxl_dev();

        let pds = PersistantDataStructs::init(dev, size);
        println!("{pds:?}");

        let pds2 = PersistantDataStructs::from_cl_sync(dev);
        println!("{pds2:?}");

        assert_eq!(pds.base, pds2.base);
        // TODO assert all equal!
    }
}
