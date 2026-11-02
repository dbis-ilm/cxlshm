use crate::core::SegmentOffset;
use crate::core::host::{LEADER_ID, PeerID};
use crate::core::{Cacheline, cxl_read_cacheline_sync};
use crate::cxl_shm::SharedMemSegmentOptions;
use crate::cxl_write_sync;
use std::sync::Arc;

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
#[deprecated]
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
#[deprecated]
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
#[deprecated]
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
#[deprecated]
pub fn cxl_typed_get_size_cl<S: CXLSharedState>(base_cl: *mut Cacheline) -> u64 {
    cxl_read_cacheline_sync(base_cl).d[OBJ_SIZE_IDX]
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
