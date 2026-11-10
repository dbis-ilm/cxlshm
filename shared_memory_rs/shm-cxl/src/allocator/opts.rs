use crate::allocator::bump::CXLBumpAlloc;
#[cfg(feature = "llfree")]
use crate::allocator::opts::CXLAllocVariant::LLfree;
use crate::allocator::opts::CXLAllocVariant::{BitMap, Bump, NoAlloc};
use crate::allocator::{CXL_ALLOC_MIN_SIZE, CXLBitMapAlloc};
use crate::core::Cacheline;
use crate::cxl::Ctx;
use crate::cxl_obj::{CXLConstantSizedObject, CXLObject, cxl_obj_from_cl_sync, cxl_sized_obj_new};
use allocator_api2::alloc::Allocator;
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
    pub size_cl: usize, // Indicates how many cachelines are under control of the MemoryManager
    pub alloc: CXLAllocVariant,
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

    // TODO maybe add a function to calcuate how much memory is allocatable with the chosen options?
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

impl CXLConstantSizedObject for MemManager {
    fn required_cachelines(ctx: &Ctx) -> usize {
        // this object occupies all memory it has been given regardless of configuration.
        // Does not reflect the allocatable memory!
        ctx.config.mem.size_cl
    }
}

impl MemManager {
    pub fn init(base_cl: *mut Cacheline, ctx: &Ctx) -> Self {
        debug!(
            "MemManager::init(base_cl={base_cl:p}, ctx={ctx:?}) -> {:?}",
            ctx.config.mem
        );

        let next_cl = cxl_sized_obj_new::<MemManager>(base_cl, &ctx);

        let remaining_space = ctx
            .config
            .mem
            .size_cl
            .saturating_sub((next_cl as usize - base_cl as usize) / 64);

        let cl_alloc = next_cl;
        let alloc_impl: CXLAlloc = match ctx.config.mem.alloc {
            NoAlloc => CXLAlloc::NoAlloc,
            Bump => CXLAlloc::Bump(CXLBumpAlloc::init(cl_alloc, remaining_space as u64, ctx)),
            BitMap => CXLAlloc::BitMap(
                CXLBitMapAlloc::try_new(cl_alloc, CXL_ALLOC_MIN_SIZE, remaining_space, ctx)
                    .unwrap(),
            ),
            #[cfg(feature = "llfree")]
            LLfree => {
                use crate::llfree::{
                    self, Alloc, FRAME_SIZE, HUGE_FRAMES, Init, LLFree, Uncached, util::alloc_buf,
                };

                let frames = remaining_space / FRAME_SIZE - 1;

                let cores = 1; // core/thread id
                let (classing, _request) = llfree::Classing::simple(cores);

                let hosts = ctx.num_hosts();
                let ms = LLFree::metadata_size(hosts, frames, &classing);

                let next_huge =
                    unsafe { next_cl.add(base_cl.align_offset(FRAME_SIZE * HUGE_FRAMES)) };
                let remote_start = unsafe { next_huge.byte_add(frames * FRAME_SIZE) };

                let meta = llfree::MetaData {
                    local: alloc_buf(ms.local),
                    remote: unsafe {
                        Uncached::from_ref(std::slice::from_raw_parts(
                            remote_start.cast(),
                            ms.remote,
                        ))
                    },
                };

                CXLAlloc::LLfree(
                    llfree::LLFree::new(
                        hosts,
                        ctx.id() as usize - 1,
                        frames,
                        Init::FreeAll,
                        &classing,
                        meta,
                    )
                    .unwrap(),
                )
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
                #[cfg(feature = "llfree")]
                LLfree => {
                    unimplemented!()
                    /*use crate::llfree::{
                        self, Alloc, FRAME_SIZE, HUGE_FRAMES, Init, LLFree, Uncached, util::alloc_buf,
                    };

                    let frames = remaining_space / FRAME_SIZE - 1;

                    let cores = 1; // core/thread id
                    let (classing, _request) = llfree::Classing::simple(cores);

                    let hosts = ctx.num_hosts();
                    let ms = LLFree::metadata_size(hosts, frames, &classing);

                    let next_huge =
                        unsafe { next_cl.add(base_cl.align_offset(FRAME_SIZE * HUGE_FRAMES)) };
                    let remote_start = unsafe { next_huge.byte_add(frames * FRAME_SIZE) };

                    let meta = llfree::MetaData {
                        local: alloc_buf(ms.local),
                        remote: unsafe {
                            Uncached::from_ref(std::slice::from_raw_parts(
                                remote_start.cast(),
                                ms.remote,
                            ))
                        },
                    };

                    CXLAlloc::LLfree(llfree::LLFree::new(
                        hosts,
                        ctx.id() as usize - 1,
                        frames,
                        Init::Skip,
                        &classing,
                        meta,
                    ).unwrap())*/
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
            CXLAlloc::LLfree(alloc) => {
                unimplemented!()
                //use llfree::Alloc;
                //alloc.get(None, request(0, 0)).unwrap()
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
    pub fn mem_free(&self, ptr: *mut Cacheline) {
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
            #[cfg(feature = "llfree")]
            CXLAlloc::LLfree(alloc) => {
                unimplemented!()
                //use llfree::Alloc;
                //alloc.put(frame, flags)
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
