use crate::allocator::bump::CXLBumpAlloc;
#[cfg(feature = "alloc-llfree")]
use crate::allocator::opts::CXLAllocVariant::LLfree;
use crate::allocator::opts::CXLAllocVariant::{BitMap, Bump, NoAlloc};
use crate::allocator::{CXL_ALLOC_MIN_SIZE, CXLBitMapAlloc};
use crate::core::Cacheline;
use crate::cxl::{
    CXLSharedState, cxl_new_sized_obj, cxl_typed_from_cl_sync, cxl_typed_get_size_cl,
};
use crate::cxl_v2::{CXLSizedObject, Ctx};

// ------------------------------------------------------
// MemOptions
// ------------------------------------------------------

#[repr(C)]
#[derive(PartialEq, Eq, Debug, Clone, Copy)]
pub enum CXLAllocVariant {
    NoAlloc,
    Bump,
    BitMap,
    #[cfg(feature = "alloc-llfree")]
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
        self.alloc == CXLAllocVariant::NoAlloc
    }

    /// Default is no allocator
    pub fn default() -> Self {
        MemOptions {
            size_cl: 0,
            alloc: NoAlloc,
        }
    }
    pub fn with_allocator(mut self, alloc: CXLAllocVariant) -> Self {
        self.alloc = alloc;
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

#[derive(Debug, Clone, Copy)]
pub struct MemManager {
    base_cl: *mut Cacheline,

    pub alloc: CXLAllocVariant,
}

impl MemManager {
    pub fn init(base_cl: *mut Cacheline, ctx: Ctx) -> Self {
        // Skip header
        let next_cl = unsafe { base_cl.add(1) };
        let remaining_space = ctx.config.mem.size_cl - (next_cl as usize - base_cl as usize);

        let cl_alloc = next_cl;
        match ctx.config.mem.alloc {
            NoAlloc => {
                panic!("init should not have been called without an alloc variant set")
            }
            Bump => {
                CXLBumpAlloc::init(cl_alloc, remaining_space as u64, ctx.num_hosts());
            }
            BitMap => {
                CXLBitMapAlloc::try_new(
                    cl_alloc,
                    CXL_ALLOC_MIN_SIZE,
                    remaining_space,
                    ctx.num_hosts(),
                )
                .unwrap();
            }
            #[cfg(feature = "alloc-llfree")]
            LLfree => {
                unimplemented!();
                /*
                llfree::LLFree::new(
                    hosts,
                    segment.id() as usize - 1,
                    frames,
                    Init::FreeAll,
                    &classing,
                    meta,
                )*/
            }
        };

        cxl_new_sized_obj::<MemManager>(base_cl, remaining_space as u64);

        MemManager {
            base_cl,
            alloc: ctx.config.mem.alloc,
        }
    }

    pub fn from_cl_sync(base_cl: *mut Cacheline, ctx: Ctx) -> Option<Self> {
        cxl_typed_from_cl_sync(base_cl, |_m| {
            let alloc_cl = unsafe { base_cl.add(1) };
            match ctx.config.mem.alloc {
                NoAlloc => {
                    panic!("from_cl should not have been called without an alloc variant set")
                }
                Bump => {
                    CXLBumpAlloc::from_cl(alloc_cl).unwrap();
                }
                BitMap => {
                    CXLBitMapAlloc::from_cl(alloc_cl).unwrap();
                }
                #[cfg(feature = "alloc-llfree")]
                LLfree => {
                    unimplemented!();
                    /*
                    llfree::LLFree::new(
                        hosts,
                        segment.id() as usize - 1,
                        frames,
                        Init::Skip,
                        &classing,
                        meta,
                    )*/
                }
            }

            MemManager {
                base_cl,
                alloc: ctx.config.mem.alloc,
            }
        })
    }

    // Future API

    pub fn mem_alloc() {}
    // OR
    pub fn mem_reserve() {}
    pub fn mem_commit() {}

    pub fn mem_copy() {}

    pub fn mem_set_owner() {}

    // Built from the previous API calls
    pub fn mem_move() {
        // copy
        // set_owner
    }

    pub fn mem_clone() {}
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
