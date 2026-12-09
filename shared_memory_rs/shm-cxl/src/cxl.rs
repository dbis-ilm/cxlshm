use crate::core::host::{LEADER_ID, PeerID};
use crate::core::{Cacheline, SegmentOffset};
use crate::cxl_shm::SharedMemSegmentOptions;
use std::sync::{Arc, OnceLock};

// ------------------------------------------------------
// Context for an instance of a CXLSharedMemory context
// ------------------------------------------------------

#[repr(C)]
#[derive(Debug, Clone)]
pub struct RuntimeContext {
    // Global offset to use when reconstructing pointers or creating SegmentOffsets
    pub mem_offset: u64,
    // This machines ID on the segment
    pub id: PeerID,
    // TODO used when trying to recover to determine if the segment is the same we expect
    pub recover_magic: u64,
    // How much memory is managed by an allocator in this segment.
    // Will be set by the allocator itself.
    pub total_alloc_mem: std::sync::OnceLock<u64>,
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
            total_alloc_mem: OnceLock::new(),
        }
    }

    pub fn default_segment_options(mem_offset: u64, id: PeerID) -> Self {
        RuntimeContext {
            mem_offset,
            id,
            recover_magic: u64::MAX, // unused
            config: SharedMemSegmentOptions::default(),
            total_alloc_mem: OnceLock::new(),
        }
    }

    pub fn default_leader() -> Self {
        RuntimeContext {
            mem_offset: 0,
            id: PeerID::from_machine_id(LEADER_ID as u16),
            recover_magic: u64::MAX, // unused
            config: SharedMemSegmentOptions::default(),
            total_alloc_mem: OnceLock::new(),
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
        (self.mem_offset + (offset as u64) * 64) as *mut Cacheline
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
