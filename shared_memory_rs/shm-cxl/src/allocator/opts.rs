use crate::allocator::bump::CXLBumpAlloc;
#[cfg(feature = "llfree")]
use crate::allocator::opts::CXLAllocVariant::LLfree;
use crate::allocator::opts::CXLAllocVariant::{BitMap, Bump, NoAlloc};
use crate::allocator::{CXL_ALLOC_MIN_SIZE, CXLBitMapAlloc};
use crate::core::Cacheline;
use crate::cxl::{
    CXLSharedState, cxl_new_sized_obj, cxl_typed_from_cl_sync, cxl_typed_get_size_cl,
};
use crate::cxl_v2::{CXLSizedObject, Ctx};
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
    #[cfg(feature = "llfree")]
    LLfree,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct MemOptions {
    size_cl: usize, // Indicates how many cachelines are under control of the MemoryManager
    alloc: CXLAllocVariant,
}
impl MemOptions {
    pub fn is_enabled(&self) -> bool {
        self.alloc != CXLAllocVariant::NoAlloc
    }

    /// Default is no allocator
    pub fn default() -> Self {
        MemOptions {
            size_cl: 0,
            alloc: CXLAllocVariant::NoAlloc,
        }
    }
    pub fn with_allocator(mut self, alloc: CXLAllocVariant) -> Self {
        self.alloc = alloc;
        self
    }
    pub fn with_size_cl(mut self, size_cl: usize) -> Self {
        self.size_cl = size_cl;
        self
    }
}

impl CXLSizedObject for MemOptions {
    fn required_cachelines(&self) -> usize {
        self.size_cl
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
    #[cfg(feature = "llfree")]
    LLfree(llfree::LLFree<'static>),
}

#[derive(Debug)]
pub struct MemManager {
    base_cl: *mut Cacheline,

    pub alloc: CXLAllocVariant,

    alloc_impl: CXLAlloc,
}

impl MemManager {
    pub fn init(base_cl: *mut Cacheline, ctx: Ctx) -> Self {
        debug!("MemManager::init(base_cl={base_cl:p}, ctx={ctx:?}) -> {:?}", ctx.config.mem);

        // Skip header
        let next_cl = unsafe { base_cl.add(1) };
        let remaining_space = ctx.config.mem.size_cl.saturating_sub(next_cl as usize - base_cl as usize);

        let cl_alloc = next_cl;
        let alloc_impl: CXLAlloc = match ctx.config.mem.alloc {
            NoAlloc => CXLAlloc::NoAlloc,
            Bump => CXLAlloc::Bump(CXLBumpAlloc::init(
                cl_alloc,
                ctx.clone(),
                remaining_space as u64,
            )),
            BitMap => CXLAlloc::BitMap(
                CXLBitMapAlloc::try_new(
                    cl_alloc,
                    CXL_ALLOC_MIN_SIZE,
                    remaining_space,
                    ctx.clone(),
                )
                .unwrap(),
            ),
            #[cfg(feature = "llfree")]
            LLfree => {
                unimplemented!();
                /*use crate::llfree::{
                    self, CacheLine, FrameId, HUGE_FRAMES, Init, LLFree, Uncached,
                    FRAME_SIZE, util::alloc_buf,
                };

                let frames = remaining_space / FRAME_SIZE - 1;

                let cores = 1; // core/thread id
                let (classing, request) = llfree::Classing::simple(cores);

                let hosts = ctx.num_hosts();
                let ms = LLFree::metadata_size(hosts, frames, &classing);

                let next_huge = unsafe { next_cl.add(base_cl.align_offset(FRAME_SIZE * HUGE_FRAMES)) };
                let remote_start = unsafe { next_huge.byte_add(frames * FRAME_SIZE) };

                let meta = llfree::MetaData {
                    local: alloc_buf(ms.local),
                    remote: unsafe {
                        Uncached::from_ref(std::slice::from_raw_parts(remote_start.cast(), ms.remote))
                    },
                };

                CXLAlloc::LLfree(llfree::LLFree::new(
                    hosts,
                    segment.id() as usize - 1,
                    frames,
                    Init::FreeAll,
                    &classing,
                    meta,
                ))*/
            }
        };

        cxl_new_sized_obj::<MemManager>(base_cl, remaining_space as u64);

        MemManager {
            base_cl,
            alloc: ctx.config.mem.alloc,
            alloc_impl,
        }
    }

    pub fn from_cl_sync(base_cl: *mut Cacheline, ctx: Ctx) -> Option<Self> {
        cxl_typed_from_cl_sync(base_cl, |_m| {
            let alloc_cl = unsafe { base_cl.add(1) };
            let alloc_impl: CXLAlloc = match ctx.config.mem.alloc {
                NoAlloc => CXLAlloc::NoAlloc,
                Bump => CXLAlloc::Bump(CXLBumpAlloc::from_cl(alloc_cl, ctx.clone()).unwrap()),
                BitMap => CXLAlloc::BitMap(CXLBitMapAlloc::from_cl(alloc_cl, ctx.clone()).unwrap()),
                #[cfg(feature = "llfree")]
                LLfree => {
                    unimplemented!();
                    /*
                    CXLAlloc::LLfree(llfree::LLFree::new(
                        hosts,
                        segment.id() as usize - 1,
                        frames,
                        Init::Skip,
                        &classing,
                        meta,
                    ))
                    */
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
            #[cfg(feature = "llfree")]
            CXLAlloc::LLfree(_alloc) => {
                unimplemented!()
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
    pub fn mem_free(&self, _ptr: *mut Cacheline) {
        match &self.alloc_impl {
            CXLAlloc::NoAlloc => {
                panic!("NoAlloc configured but tried MemManager::mem_free");
            }
            CXLAlloc::Bump(_alloc) => {
                unimplemented!()
            }
            CXLAlloc::BitMap(_alloc) => {
                unimplemented!()
            }
            #[cfg(feature = "llfree")]
            CXLAlloc::LLfree(_alloc) => {
                unimplemented!()
            }
        }
    }
}

impl CXLSharedState for MemManager {
    fn required_cxl_shared_state_cachelines_static() -> usize {
        unimplemented!()
    }
    fn required_cxl_shared_state_cachelines_n(_n: usize) -> usize {
        unimplemented!()
    }
    fn required_cxl_shared_state_cachelines(&self) -> usize {
        cxl_typed_get_size_cl::<MemManager>(self.base_cl) as usize
    }
    fn get_cxl_type_id() -> u64 {
        0x1337
    }
}

impl CXLSizedObject for MemManager {
    fn required_cachelines(&self) -> usize {
        cxl_typed_get_size_cl::<MemManager>(self.base_cl) as usize
    }
}
