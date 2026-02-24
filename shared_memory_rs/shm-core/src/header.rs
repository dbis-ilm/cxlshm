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
    pub offset: ShmOffset,
    pub size_bytes: u64,
}

impl ShmObj {
    pub const EMPTY: ShmObj = ShmObj {
        offset: ShmOffset::NULL,
        size_bytes: 0,
    };

    pub fn is_set(self) -> bool {
        !self.offset.is_null()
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
