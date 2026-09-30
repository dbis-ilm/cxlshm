use log::debug;

use crate::core::{Cacheline, SegmentOffset, cxl_read_cacheline_sync};
use crate::cxl::CUSTOM_FIELD_IDX_START;
use crate::cxl::cxl_typed_from_cl_sync;
use crate::cxl::{CXLSharedState, cxl_typed_new_sync};
use crate::cxl_v2::CXLSizedObject;
use crate::cxl_write_sync;
use crate::mutex::{CXLMutexGuarded, CXLMutexImpl};

// Static; offset to the start of the free space where we can alloacte from.
const FREE_START_OFFSET_IDX: usize = CUSTOM_FIELD_IDX_START;
// Dynamic; Updated to indicate current state.
const BUMP_OFFSET_IDX: usize = CUSTOM_FIELD_IDX_START + 1;
// Dynamic; Max offset until where we can allocate.
// Could be updated during lifetime.
const MAX_BUMP_OFFSET_IDX: usize = CUSTOM_FIELD_IDX_START + 2;

/// A really simple bump alloc.
/// Cross host lock.
/// Allocate cachelines.
/// Reset function that marks all allocations as freed.
#[derive(Debug, Clone, Copy)]
pub struct CXLBumpAlloc {
    /// Start of this structure
    pub base_cl: *mut Cacheline,

    /// CXL lock to ensure only a single host edits fields
    lock: CXLMutexImpl,
}

impl CXLBumpAlloc {
    #[inline]
    fn read_meta(&self) -> Cacheline {
        cxl_read_cacheline_sync(self.base_cl)
    }
    #[inline]
    fn meta_get_free_space_start_offset(cl: &Cacheline) -> SegmentOffset {
        cl.d[FREE_START_OFFSET_IDX] as SegmentOffset
    }
    #[inline]
    fn meta_get_bump_offset(cl: &Cacheline) -> SegmentOffset {
        cl.d[BUMP_OFFSET_IDX] as SegmentOffset
    }
    #[inline]
    fn meta_get_max_offset(cl: &Cacheline) -> SegmentOffset {
        cl.d[MAX_BUMP_OFFSET_IDX] as SegmentOffset
    }

    /// Create this allocator at the given starting address `base_cl`.
    /// Allows to allocate up to `capacity_cls` cachelines.
    pub fn init(base_cl: *mut Cacheline, capacity_cls: u64, hosts: usize) -> Self {
        debug!(
            "CXLBumpAlloc::init(base_cl={base_cl:p}, capacity_cls={capacity_cls}, hosts={hosts})"
        );

        // Create Header
        cxl_typed_new_sync::<Self>(base_cl);
        let mut next_cl = unsafe { base_cl.add(1) };

        // Create Lock
        let lock = CXLMutexImpl::init(next_cl, hosts);
        next_cl = unsafe { next_cl.add(lock.required_cachelines()) };

        // (Header + Lock) as offset
        let free_start_offset = Cacheline::ptr_to_offset(next_cl);

        // Max offset is base_cl + capacity_cls
        let allocator_max_offset =
            Cacheline::ptr_to_offset(unsafe { base_cl.add(capacity_cls as usize) });

        // Store state in CXL
        cxl_write_sync!((
            base_cl=>[
                // The start of the allocatable memory as an offset
                (FREE_START_OFFSET_IDX, free_start_offset as u64),
                // The bump counter as an offset
                (BUMP_OFFSET_IDX, free_start_offset as u64),
                // Max cacheline offset we can allocate to as an offset
                (MAX_BUMP_OFFSET_IDX, allocator_max_offset as u64)
            ]
        ));

        CXLBumpAlloc { base_cl, lock }
    }

    ///Reconstruct from shared memory at `base_cl`.
    pub fn from_cl_sync(base_cl: *mut Cacheline) -> Option<Self> {
        cxl_typed_from_cl_sync(base_cl, |_meta| {
            let lock_cl = unsafe { base_cl.add(1) };
            let lock = CXLMutexImpl::from_cl_sync(lock_cl).unwrap();

            Self { base_cl, lock }
        })
    }

    /// Allocates `cacheline_count` of memory.
    /// OOM panic while holding a cross host lock ...
    pub fn allocate(&self, cacheline_count: usize) -> *mut Cacheline {
        let _g = self.lock.lock_guard();

        // Read metadata fresh from source
        let m = self.read_meta();
        let current_bump_offset = CXLBumpAlloc::meta_get_bump_offset(&m);
        let max_bump_offset = CXLBumpAlloc::meta_get_max_offset(&m);

        // free_start + previous_used + allocation_size
        let new_bump_offset = current_bump_offset + (cacheline_count as u64);

        // Check if we have space
        // TODO this should not panic while we hold a cross host lock?
        // For now thats just how it is... we cant recover anyway.
        assert!(new_bump_offset <= max_bump_offset, "bump alloc OOM");

        // Allocate -> bump used counter
        cxl_write_sync!((self.base_cl, BUMP_OFFSET_IDX, new_bump_offset));

        // Return host local pointer to start of allocation
        Cacheline::ptr_from_offset(current_bump_offset)
    }

    /// Resets the used counter exxentially freeing all controlled memory.
    pub fn reset(&self) {
        let _g = self.lock.lock_guard();
        let m = self.read_meta();
        let free_space_start_offset = CXLBumpAlloc::meta_get_free_space_start_offset(&m);
        cxl_write_sync!((self.base_cl, BUMP_OFFSET_IDX, free_space_start_offset));
    }
}

// Old trait; just here to be replaced once i throw that thing out
impl CXLSharedState for CXLBumpAlloc {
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
        0xABCD_9876
    }
}

impl CXLSizedObject for CXLBumpAlloc {
    fn required_cachelines(&self) -> usize {
        // Metadata + allocatable memory
        let m = self.read_meta();
        CXLBumpAlloc::meta_get_max_offset(&m) as usize
            - Cacheline::ptr_to_offset(self.base_cl) as usize
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::core::{host::set_machine_id, set_global_offset};
    use log::*;
    use std::alloc::Layout;

    #[test]
    fn base() {
        let _ = env_logger::try_init();

        set_machine_id(1);
        set_global_offset(0);

        // ── Setup ──────────────────────────────────────────────────────────
        let capacity_cls: u64 = 128;
        let heap_bytes = capacity_cls as usize * 64;
        let heap = unsafe { std::alloc::alloc(Layout::from_size_align(heap_bytes, 64).unwrap()) };
        let base = heap as *mut Cacheline;

        // ═══════════════════════════════════════════════════════════════════
        // 1. init / from_cl_sync must yield identical views
        // ═══════════════════════════════════════════════════════════════════
        let a = CXLBumpAlloc::init(base, capacity_cls, 2);
        let mut ma = a.read_meta();
        Cacheline::print_hex(&mut ma);
        assert_eq!(
            a.required_cachelines(),
            capacity_cls as usize,
            "Required cachelines calculation broken"
        );

        let b = CXLBumpAlloc::from_cl_sync(base).expect("from_cl_sync failed");
        let mut mb = b.read_meta();
        Cacheline::print_hex(&mut mb);
        assert_eq!(
            b.required_cachelines(),
            capacity_cls as usize,
            "Required cachelines calculation broken"
        );

        assert_eq!(
            CXLBumpAlloc::meta_get_free_space_start_offset(&ma),
            CXLBumpAlloc::meta_get_free_space_start_offset(&mb),
            "free_start mismatch"
        );
        assert_eq!(
            CXLBumpAlloc::meta_get_bump_offset(&ma),
            CXLBumpAlloc::meta_get_bump_offset(&mb),
            "bump_offset mismatch"
        );
        assert_eq!(
            CXLBumpAlloc::meta_get_max_offset(&ma),
            CXLBumpAlloc::meta_get_max_offset(&mb),
            "max_offset mismatch"
        );

        let free_start = CXLBumpAlloc::meta_get_free_space_start_offset(&ma);
        let max_off = CXLBumpAlloc::meta_get_max_offset(&ma);
        let allocatable_cls = (max_off - free_start) as usize;
        info!("free_start={free_start:#x} max={max_off:#x} allocatable_cls={allocatable_cls}");

        // ═══════════════════════════════════════════════════════════════════
        // 2. Allocate via A → B must see the updated bump
        // ═══════════════════════════════════════════════════════════════════
        let p1 = a.allocate(8);
        assert_eq!(
            p1,
            Cacheline::ptr_from_offset(free_start),
            "first alloc must be at free_start"
        );

        // B reads the same CXL state → bump advanced by 8 CLs
        let mb2 = b.read_meta();
        assert_eq!(
            CXLBumpAlloc::meta_get_bump_offset(&mb2),
            free_start + 8,
            "B must see A's bump"
        );

        // B allocates → continues where A left off
        let p2 = b.allocate(16);
        assert_eq!(
            p2,
            Cacheline::ptr_from_offset(free_start + 8),
            "B continues after A"
        );

        // A reads → sees B's bump too
        let ma2 = a.read_meta();
        assert_eq!(
            CXLBumpAlloc::meta_get_bump_offset(&ma2),
            free_start + 24,
            "A must see B's bump"
        );

        // ═══════════════════════════════════════════════════════════════════
        // 3. Symmetric: allocate via B → A sees it
        // ═══════════════════════════════════════════════════════════════════
        let p3 = b.allocate(4);
        assert_eq!(p3, Cacheline::ptr_from_offset(free_start + 24));

        let ma3 = a.read_meta();
        assert_eq!(
            CXLBumpAlloc::meta_get_bump_offset(&ma3),
            free_start + 28,
            "A must see B's second bump"
        );

        let p4 = a.allocate(2);
        assert_eq!(p4, Cacheline::ptr_from_offset(free_start + 28));

        // ═══════════════════════════════════════════════════════════════════
        // 4. Reset via A → B allocates from the start again
        // ═══════════════════════════════════════════════════════════════════
        a.reset();

        let p5 = b.allocate(8);
        assert_eq!(p5, p1, "post-reset alloc via B must return to free_start");

        let ma4 = a.read_meta();
        assert_eq!(
            CXLBumpAlloc::meta_get_bump_offset(&ma4),
            free_start + 8,
            "A must see post-reset bump"
        );

        // ═══════════════════════════════════════════════════════════════════
        // 5. Edge cases
        // ═══════════════════════════════════════════════════════════════════

        // 5a. Exact-fit: one alloc fills the entire remaining region.
        b.reset();
        let p_exact = a.allocate(allocatable_cls);
        assert_eq!(p_exact, Cacheline::ptr_from_offset(free_start));

        // 5b. Any further alloc must panic (OOM).
        let oom = std::panic::catch_unwind(|| {
            b.allocate(1);
        });
        assert!(oom.is_err(), "expected OOM panic when region is full");

        // 5c. Off-by-one: fill all but 1 CL, then ask for 2 → panic.
        a.reset();
        let _ = a.allocate(allocatable_cls - 1);
        let oom2 = std::panic::catch_unwind(|| {
            b.allocate(2);
        });
        assert!(oom2.is_err(), "expected OOM (asked 2 CLs, only 1 remains)");

        // 5d. But exactly the last remaining CL succeeds.
        let p_last = b.allocate(1);
        assert_eq!(
            p_last,
            Cacheline::ptr_from_offset(free_start + (allocatable_cls as u64 - 1)),
            "exact last CL must succeed"
        );

        // 5e. Both references still functional after panics (lock released by guard drop).
        a.reset();
        let pf_a = a.allocate(1);
        let pf_b = b.allocate(1);
        assert_eq!(pf_a, Cacheline::ptr_from_offset(free_start));
        assert_eq!(pf_b, Cacheline::ptr_from_offset(free_start + 1));
    }
}
