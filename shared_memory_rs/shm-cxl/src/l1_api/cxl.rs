use crate::cxl_write;
use crate::l0_api::primitives::Cacheline;
use crate::l0_api::primitives::cxl_read_cacheline;
use std::mem::transmute;
use std::time::SystemTime;

// ------------------------------------------------------
// CXL Shared Memory Allocator Data Structures
// ------------------------------------------------------
// Problems: Lock starvation? -> When a host goes down and never comes back?
// Or is that handeld by Peterson?

///
/// PersistantDataStructs stored in CXL shared memory.
///
/// Layout:
///
/// | [CL0] Header | [CL1-3] 2 Host Global Lock | [CLn] MetaData (Trees? Free Logs? IPC data?) | [CLm] Free Space |
///
/// This structure keeps track of all placed and required persistent structures.
///
#[derive(Debug)]
pub struct PersistantDataStructs<'a> {
    // Header
    cl_header: *mut Cacheline,
    header: Header, // TODO make this into an object that handles easier than a mut pointer to header.

    // Global lock
    pub cl_locks: *mut Cacheline,
    //mutex: PetersonLock,

    // Allocator specifcs
    // Tree for big allocations
    cl_alloc_tree: *mut Cacheline,
    pub alloc_tree: &'a mut [u8],
    // Free list
    cl_alloc_free_lists: *mut Cacheline,
    alloc_free_lists: &'a mut [u8],

    // IPC specifics
    cl_ipc_base: *mut Cacheline,
    ipc_base: &'a mut [u8],

    // Pointer to where the actual allocatable memory is located.
    pub free_space_start: *mut u8,
}
impl<'a> PersistantDataStructs<'a> {
    /// addr must be the base addr where CXL shared memory is mapped into this process address space.
    /// `force_rest` clears all persistent data strucutres.
    pub fn load(addr: *mut Cacheline, force_rest: bool) -> PersistantDataStructs<'a> {
        let header = Header::load(addr, force_rest);

        let cl_locks = unsafe { addr.add(1) };
        // TODO init locks

        let cl_alloc_tree = unsafe { cl_locks.add(3) };
        let alloc_tree = unsafe { std::slice::from_raw_parts_mut(cl_alloc_tree as *mut u8, 4096) };
        // TODO init trees

        let cl_alloc_free_lists = unsafe { cl_alloc_tree.add(alloc_tree.len()) };
        let alloc_free_lists =
            unsafe { std::slice::from_raw_parts_mut(cl_alloc_free_lists as *mut u8, 1024) };
        // TODO init free lists
        //

        let cl_ipc_base = unsafe { cl_alloc_free_lists.add(alloc_free_lists.len()) };
        let ipc_base = unsafe { std::slice::from_raw_parts_mut(cl_ipc_base as *mut u8, 8192) };

        let free_space_start = (cl_ipc_base as usize + 8192).next_multiple_of(2 << 20) as *mut u8;
        //let align_offset = unsafe { cl_ipc_base.add(1024).add(cl_ipc_base.add(1024).align_offset(2 << 20)) };

        // TODO add a sanity check here

        PersistantDataStructs {
            header,
            cl_header: addr,
            cl_locks,
            cl_alloc_tree,
            alloc_tree,
            cl_alloc_free_lists,
            alloc_free_lists,
            cl_ipc_base,
            ipc_base,
            free_space_start,
        }
    }

    /// Pointer to the start of the IPC region (cacheline-aligned).
    pub fn ipc_base_ptr(&self) -> *mut u8 {
        self.cl_ipc_base as *mut u8
    }

    /// Total bytes available in the IPC region.
    pub fn ipc_base_len(&self) -> usize {
        self.ipc_base.len()
    }

    /// Pointer to the start of the IPC region as cacheline pointer.
    pub fn ipc_base_cl(&self) -> *mut Cacheline {
        self.cl_ipc_base
    }
}

/// Header to describe persistent allocation state stored within CXL shared memory.
/// Using this struct will yield a copy which represents the state during intial read.
#[repr(C, align(64))]
#[derive(Debug)]
struct Header {
    /// A magic number used to check if the persistent memory contains the allocator state
    magic: usize, // 1.. Check -> Fast success if valid else continue
    random: usize, // 2. Check -> roundtrip check to ensure we are only one trying to init
    magic_valid: usize, // 3. Check -> Signal set once the whole init is done. Others shall spin here?
    /// The unix timestamp when this structure was created
    init_timestamp: SystemTime,
    /// The size used when this structure was initliazed
    init_param_size: usize,
}

impl Header {
    /// Magic marking the meta frame.
    const MAGIC: usize = 0x_dead_beef;

    pub fn is_valid(&self) -> bool {
        println!("{:#x?}", self);
        self.magic == Header::MAGIC
    }

    /// addr must be the base addr where CXL shared memory is mapped into this process address space.
    /// `force_rest` clears all persistent data strucutres.
    pub fn load(addr_as_cl: *mut Cacheline, force_rest: bool) -> Header {
        // TODO this needs to be way more sophisitcated!
        // When we read the line and determine it to be invalid we gotta make sure that its still that before we write?
        // Or we write and put something random in there, then read again -> still the same random thing then we can be
        // sure that we won the init?

        if force_rest {
            // Reset shared state to known inital state
            // TODO add SystemTime and init_param_size
            cxl_write!(
                (addr_as_cl => [
                    (0, Header::MAGIC),
                    (1, 1),
                    (2, 2),
                    (3, 3),
                    (4, 4),
                    (5, 5),
                    (6, 6),
                    (7, 7)
                ])
            );
        }

        // Cache bypassing read directly from CXL memory
        let cl = cxl_read_cacheline(addr_as_cl);
        let res = unsafe { transmute::<Cacheline, Header>(cl) };

        match res.is_valid() {
            false => panic!("CXL Header::load: Failed validity check"),
            true => res,
        }
    }

    pub fn finish() {
        // Set magic_valid if we were the ones creating all persistent state
    }
}
