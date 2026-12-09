use crate::CXLSharedMemSegment;
use crate::allocator::alloc::CXLAllocVariant::{BitMap, Bump, LLfree, NoAlloc};
use crate::allocator::bump::CXLBumpAlloc;
use crate::allocator::{CXL_ALLOC_MIN_SIZE, CXLBitMapAlloc};
use crate::core::Cacheline;
use crate::cxl::Ctx;
use crate::cxl_obj::{
    CXLConstantSizedObject, CXLObject, METADATA_SIZE_CL, cxl_obj_from_cl_sync, cxl_sized_obj_new,
};
use llfree::{FRAME_SIZE, FrameId, LLFree};
use log::debug;
use std::panic;

// ------------------------------------------------------
// MemOptions
// ------------------------------------------------------

#[repr(C)]
#[derive(PartialEq, Eq, Debug, Clone, Copy)]
pub enum CXLAllocVariant {
    NoAlloc,
    Bump,
    BitMap,
    LLfree,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct MemOptions {
    pub alloc: CXLAllocVariant,
}
impl MemOptions {
    pub fn is_enabled(&self) -> bool {
        self.alloc != CXLAllocVariant::NoAlloc
    }

    /// Default is no allocator
    pub fn default() -> Self {
        MemOptions {
            alloc: CXLAllocVariant::NoAlloc,
        }
    }
    pub fn with_allocator(mut self, alloc: CXLAllocVariant) -> Self {
        self.alloc = alloc;
        self
    }
}

// ------------------------------------------------------
// MemManager
// ------------------------------------------------------

#[derive(Debug)]
enum CXLAlloc {
    NoAlloc,
    Bump(CXLBumpAlloc),
    BitMap(CXLBitMapAlloc),
    LLfree {
        llfree: LLFree<'static>,
        start: *mut Cacheline,
    },
}

#[derive(Debug)]
pub struct MemManager {
    base_cl: *mut Cacheline,

    pub alloc: CXLAllocVariant,

    alloc_impl: CXLAlloc,
}

impl CXLConstantSizedObject for MemManager {
    fn required_cachelines(ctx: &Ctx) -> usize {
        if ctx.config.mem.is_enabled() {
            // Region incl. our meta line; 1 = header, so no self-reference, no cycle.
            (ctx.config.size / 64)
                .saturating_sub(CXLSharedMemSegment::static_metadata_cachelines(ctx))
        } else {
            METADATA_SIZE_CL
        }
    }
}

impl MemManager {
    pub fn init(base_cl: *mut Cacheline, ctx: &Ctx) -> Self {
        debug!(
            "MemManager::init(base_cl={base_cl:p}, ctx={ctx:?}) -> {:?}",
            ctx.config.mem
        );

        let next_cl = cxl_sized_obj_new::<MemManager>(base_cl, &ctx);

        // We assume to be the last object created so we own the whole rest
        let meta_cls = (next_cl as usize - base_cl as usize) / size_of::<Cacheline>();
        let total_cls = ctx.config.size / 64;
        let remaining_space_cl = total_cls.saturating_sub(meta_cls);

        let cl_alloc = next_cl;
        let alloc_impl: CXLAlloc = match ctx.config.mem.alloc {
            NoAlloc => CXLAlloc::NoAlloc,
            Bump => CXLAlloc::Bump(CXLBumpAlloc::init(cl_alloc, remaining_space_cl as u64, ctx)),
            BitMap => CXLAlloc::BitMap(
                CXLBitMapAlloc::try_new(cl_alloc, CXL_ALLOC_MIN_SIZE, remaining_space_cl, ctx)
                    .unwrap(),
            ),
            LLfree => {
                let (llfree, start) =
                    super::cxl_llfree::initialize(next_cl, remaining_space_cl, ctx);
                CXLAlloc::LLfree { llfree, start }
            }
        };

        MemManager {
            base_cl,
            alloc: ctx.config.mem.alloc,
            alloc_impl,
        }
    }

    pub fn from_cl(base_cl: *mut Cacheline, ctx: &Ctx) -> Self {
        cxl_obj_from_cl_sync(base_cl, |_m, alloc_cl| {
            let alloc_impl: CXLAlloc = match ctx.config.mem.alloc {
                NoAlloc => CXLAlloc::NoAlloc,
                Bump => CXLAlloc::Bump(CXLBumpAlloc::from_cl(alloc_cl, ctx)),
                BitMap => CXLAlloc::BitMap(CXLBitMapAlloc::from_cl(alloc_cl, ctx)),
                LLfree => {
                    let (llfree, start) = super::cxl_llfree::from_cl(alloc_cl, ctx);
                    CXLAlloc::LLfree { llfree, start }
                }
            };

            MemManager {
                base_cl,
                alloc: ctx.config.mem.alloc,
                alloc_impl,
            }
        })
    }

    // Future API

    pub fn mem_alloc(&self, cacheline_count: usize) -> *mut Cacheline {
        match &self.alloc_impl {
            CXLAlloc::NoAlloc => {
                panic!("NoAlloc configured but tried MemManager::mem_alloc");
            }
            CXLAlloc::Bump(alloc) => alloc.allocate(cacheline_count),
            CXLAlloc::BitMap(alloc) => {
                alloc.try_alloc(cacheline_count * 64).unwrap() as *mut Cacheline
            }

            CXLAlloc::LLfree { llfree, start } => {
                let (id, _) = llfree
                    .get(None, super::cxl_llfree::request(cacheline_count))
                    .unwrap();
                unsafe { start.add((id.0 * FRAME_SIZE) / size_of::<Cacheline>()) }
            }
        }
    }
    // OR
    pub fn mem_reserve(&self) {}
    pub fn mem_commit(&self) {}

    pub fn mem_copy(&self) {}

    pub fn mem_set_owner(&self) {}

    // Built from the previous API calls
    pub fn mem_move(&self) {
        // copy
        // set_owner
    }

    pub fn mem_clone(&self) {}

    /// Calls free on the alloc variant
    pub fn mem_free(&self, ptr: *mut Cacheline /*, cacheline_count */) {
        match &self.alloc_impl {
            CXLAlloc::NoAlloc => {
                panic!("NoAlloc configured but tried MemManager::mem_free");
            }
            CXLAlloc::Bump(_alloc) => {
                // Bump has no free. It frees all once its dropped.
            }
            CXLAlloc::BitMap(alloc) => {
                //alloc.deallocate(ptr, layout);
            }

            CXLAlloc::LLfree { llfree, start } => {
                let cacheline_count = todo!("Give me size plz");
                let offset = unsafe { ptr.byte_offset_from(*start) };
                assert!(offset >= 0);
                let id = FrameId(offset as usize / FRAME_SIZE);
                llfree
                    .put(id, super::cxl_llfree::request(cacheline_count))
                    .unwrap();
            }
        }
    }
}

impl CXLObject for MemManager {
    fn obj_type_id() -> u64 {
        0x1337
    }

    fn base_cl(&self) -> *mut Cacheline {
        self.base_cl
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cxl_shm::SharedMemSegmentOptions;
    use crate::utils::test::open_test_dev_for_leader;

    fn run(alloc_variant: CXLAllocVariant) {
        let size = 1 << 22;
        let opts = SharedMemSegmentOptions::default()
            .with_size(size)
            .with_mem_opts(MemOptions::default().with_allocator(alloc_variant));
        let (base, ctx) = open_test_dev_for_leader(&opts);

        let _mm = MemManager::init(base, &ctx);

        match (ctx.total_alloc_mem.get(), alloc_variant != NoAlloc) {
            (Some(&total), true) => {
                assert!(total > 0, "total_alloc_mem should be positive, got {total}");
                assert!(
                    total < size as u64,
                    "total_alloc_mem ({total}) should be less than segment size ({size})"
                );
            }
            (None, true) => panic!("total_alloc_mem was not set after init"),
            (Some(&v), false) => panic!("total_alloc_mem should be unset for NoAlloc, got {v}"),
            (None, false) => {}
        }
    }

    #[test]
    fn total_alloc_mem_set_bump() {
        run(CXLAllocVariant::Bump);
    }

    #[test]
    fn total_alloc_mem_set_bitmap() {
        run(CXLAllocVariant::BitMap);
    }

    #[test]
    fn total_alloc_mem_set_llfree() {
        run(CXLAllocVariant::LLfree);
    }

    #[test]
    fn total_alloc_mem_unset_no_alloc() {
        run(CXLAllocVariant::NoAlloc);
    }
}
