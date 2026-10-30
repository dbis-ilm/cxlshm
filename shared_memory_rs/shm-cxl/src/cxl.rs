use crate::core::host::{LEADER_ID, MACHINE_ID_INVALID, PeerMachineID};
use crate::core::{Cacheline, cxl_read_cacheline_sync};
use crate::cxl_v2::CXLSizedObject;
use crate::cxl_write_sync;
#[cfg(feature = "metric-timer")]
use crate::utils::timestamps::SpinCounter;
use std::mem::transmute;
use std::time::{SystemTime, UNIX_EPOCH};

// ------------------------------------------------------
// CXL Shared Memory Data Structures
// ------------------------------------------------------

/// A trait that enables CXL functionality for shared data structures
/// Implementing it allows using cxl_typed_* functions to have
/// ref counter behaviour.
pub trait CXLSharedState {
    /// Returns amount of Cacheline are required for the static version
    fn required_cxl_shared_state_cachelines_static() -> usize;
    /// Returns how many Cachelines this structure requires when used with dynamic size `n`
    fn required_cxl_shared_state_cachelines_n(n: usize) -> usize;

    /// Returns how many Cachelines this structure currently requires.
    fn required_cxl_shared_state_cachelines(&self) -> usize;

    /// A unique ID to identify the type
    fn get_cxl_type_id() -> u64;
}

// ------------------------------------------------------
// CXL Shared Memory Data Structures
// ------------------------------------------------------

const TYPE_ID_IDX: usize = 0;
const REF_COUNTER_IDX: usize = 1;
const OBJ_SIZE_IDX: usize = 2;

pub const CUSTOM_FIELD_IDX_START: usize = 3;
pub const CUSTOM_FIELD_IDX_END: usize = 7;

/// Creates the allocation metadata for a newly created data structure.
/// Requires external locking.
pub fn cxl_typed_new_sync<S: CXLSharedState>(base_cl: *mut Cacheline) {
    cxl_write_sync!((base_cl => [
        (TYPE_ID_IDX, S::get_cxl_type_id()),
        (REF_COUNTER_IDX, 1)
    ]));
}

pub fn cxl_new_sized_obj<S: CXLSharedState>(base_cl: *mut Cacheline, obj_size: u64) {
    cxl_write_sync!((base_cl => [
        (TYPE_ID_IDX, S::get_cxl_type_id()),
        (REF_COUNTER_IDX, 1),
        (OBJ_SIZE_IDX, obj_size)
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
            "cxl type mismatch: expected {:x}, found {:x}",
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
    let updated_ref_counter = meta.d[REF_COUNTER_IDX];
    if updated_ref_counter == 0 {
        true
    } else {
        let updated_ref_counter = meta.d[REF_COUNTER_IDX] - 1;
        cxl_write_sync!((base_cl, REF_COUNTER_IDX, updated_ref_counter));
        if updated_ref_counter > 1 { false } else { true }
    }
}

/// How many cachelines this object requires at runtime
pub fn cxl_typed_get_size_cl<S: CXLSharedState>(base_cl: *mut Cacheline) -> u64 {
    cxl_read_cacheline_sync(base_cl).d[OBJ_SIZE_IDX]
}

/// Allows interaction with the shared state stored in CXL shared memory
pub struct CXLSharedObjectState {
    base_cl: *mut Cacheline,
}
impl CXLSharedObjectState {
    pub fn new_sync(base_cl: *mut Cacheline, cxl_type_id: u64) -> Self {
        cxl_write_sync!((base_cl => [
            (TYPE_ID_IDX, cxl_type_id),
            (REF_COUNTER_IDX, 1)
        ]));
        CXLSharedObjectState { base_cl }
    }
    pub fn from_cl_sync(base_cl: *mut Cacheline, cxl_type_id: u64) -> Option<Self> {
        let meta = cxl_read_cacheline_sync(base_cl);
        if meta.d[TYPE_ID_IDX] != cxl_type_id {
            log::error!(
                "cxl type mismatch: expected {:x}, found {:x}",
                cxl_type_id,
                meta.d[TYPE_ID_IDX]
            );
            return None;
        }
        cxl_write_sync!((base_cl, REF_COUNTER_IDX, meta.d[REF_COUNTER_IDX] + 1));
        Some(CXLSharedObjectState { base_cl })
    }
}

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

    /// Transmute Cacheline into the CXLSharedStateHeader
    /// Blocks until init has been finished.
    pub fn blocking_from_cl_sync(base_cl: *mut Cacheline) -> Self {
        #[cfg(feature = "metric-timer")]
        let mut spins = SpinCounter::new();
        loop {
            let cl = cxl_read_cacheline_sync(base_cl);
            let header = unsafe { transmute::<Cacheline, CXLSharedStateHeader>(cl) };
            if header.is_init_finished() {
                return header;
            }
            #[cfg(feature = "metric-timer")]
            spins.wait();
        }
    }

    /// Treats `base_cl` as the base addr where CXL shared memory structures are located
    pub fn init(
        base_cl: *mut Cacheline,
        shared_memory_size: usize,
        num_hosts: PeerMachineID,
    ) -> CXLSharedStateHeader {
        assert_ne!(num_hosts, MACHINE_ID_INVALID);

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
                (3, shared_memory_size),
                (4, num_hosts),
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
}

impl CXLSharedState for CXLSharedStateHeader {
    fn required_cxl_shared_state_cachelines_static() -> usize {
        unimplemented!()
    }
    fn required_cxl_shared_state_cachelines_n(_n: usize) -> usize {
        unimplemented!()
    }
    fn required_cxl_shared_state_cachelines(&self) -> usize {
        unimplemented!()
    }
    fn get_cxl_type_id() -> u64 {
        CXLSharedStateHeader::MAGIC
    }
}

impl CXLSizedObject for CXLSharedStateHeader {
    fn required_cachelines(&self) -> usize {
        1
    }
}
