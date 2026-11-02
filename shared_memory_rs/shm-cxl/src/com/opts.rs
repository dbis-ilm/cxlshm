use crate::com::barrier::CXLBarrier;
use crate::com::ipc::{CXLIpc, CXLIpcOptions};
use crate::com::pipe::{NamedPipeOptions, NamedPipes};
use crate::core::Cacheline;
use crate::cxl::Ctx;
use crate::cxl_obj::{CXLConfigurationObject, CXLObject, cxl_sized_obj_from_cl_sync, cxl_sized_obj_new};
use log::debug;

// ------------------------------------------------------
// ComOptions
// ------------------------------------------------------

#[derive(Debug, Copy, Clone)]
#[repr(C)]
pub struct ComOptions {
    // Config of the IPC
    pub ipc_opts: CXLIpcOptions,
    //
    pub include_named_pipes: bool,
    pub named_pipe_options: NamedPipeOptions,
}
impl ComOptions {
    ///
    pub fn default() -> Self {
        let ipc_opts = CXLIpcOptions::default();
        ComOptions {
            ipc_opts,
            include_named_pipes: false,
            named_pipe_options: NamedPipeOptions::default(),
        }
    }
    pub fn with_ipc_options(mut self, ipc_opts: CXLIpcOptions) -> Self {
        self.ipc_opts = ipc_opts;
        self
    }
    pub fn with_named_pipes(mut self) -> Self {
        self.include_named_pipes = true;
        self
    }
}

impl CXLConfigurationObject for ComOptions {
    fn required_cachelines(ctx: &Ctx) -> usize {
        // IPC + Pipe
        let base = ctx.config.com.ipc_opts.required_cachelines(ctx);
        if ctx.config.com.include_named_pipes {
            base + ctx.config.com.named_pipe_options.required_cachelines(ctx)
        } else {
            base
        }
    }
}

// ------------------------------------------------------
// ComManager
// ------------------------------------------------------

#[derive(Debug)]
pub struct ComManager {
    //
    pub base_cl: *mut Cacheline,
    //
    pub barrier: CXLBarrier,
    //
    pub ipc: CXLIpc,
    //
    pub named_pipes: Option<NamedPipes>,
}

impl ComManager {
    pub fn init(base_cl: *mut Cacheline, ctx: Ctx) -> Self {
        debug!("ComManager::init(base_cl={base_cl:p}, ctx={ctx:?})");

        // Skip Metadata
        let mut next_cl = unsafe { base_cl.add(1) };

        // Barrier
        let cl_barrier = next_cl;
        let barrier = CXLBarrier::init(cl_barrier, ctx.clone());
        next_cl = unsafe { next_cl.add(barrier.required_cxl_shared_state_cachelines()) };
        debug!(
            "ComManager::init()   Barrier: {} <-> {}",
            ctx.cl_to_offset(cl_barrier),
            ctx.cl_to_offset(next_cl)
        );

        // IPC state structure
        let cl_ipc = next_cl;
        let ipc = CXLIpc::init(cl_ipc, ctx.clone());
        next_cl = unsafe { next_cl.add(ipc.required_cxl_shared_state_cachelines()) };
        debug!(
            "ComManager::init()   IPC: {} <-> {}",
            ctx.cl_to_offset(cl_ipc),
            ctx.cl_to_offset(next_cl)
        );

        // Named pipes stuff
        let named_pipes = if ctx.config.com.include_named_pipes {
            let cl_named_pipes_base = next_cl;
            let named_pipes = NamedPipes::init(cl_named_pipes_base, ctx.clone());
            next_cl = unsafe { next_cl.add(named_pipes.required_cxl_shared_state_cachelines()) };
            debug!(
                "ComManager::init()   NamedPipes: {} <-> {}",
                ctx.cl_to_offset(cl_named_pipes_base),
                ctx.cl_to_offset(next_cl)
            );
            Some(named_pipes)
        } else {
            None
        };

        let struct_size_cl = (next_cl as u64 - base_cl as u64).div_ceil(64);
        debug!("ComManager::init()   overall size: {struct_size_cl}");

        cxl_sized_obj_new::<ComManager>(base_cl, struct_size_cl);

        ComManager {
            base_cl,
            ipc,
            barrier,
            named_pipes,
        }
    }

    pub fn from_cl_sync(base_cl: *mut Cacheline, ctx: Ctx) -> Option<Self> {
        cxl_sized_obj_from_cl_sync::<Self>(base_cl, |_meta, next_cl| {
            let cl_barrier = next_cl;
            let barrier = CXLBarrier::from_cl(cl_barrier, ctx.clone()).unwrap();
            next_cl = barrier.next_cl();
            debug!(
                "ComManager::init()   Barrier: {} <-> {}",
                ctx.cl_to_offset(cl_barrier),
                ctx.cl_to_offset(next_cl)
            );

            // IPC state
            let cl_ipc = next_cl;
            let ipc = CXLIpc::from_cl_sync(cl_ipc, ctx.clone()).unwrap();
            next_cl = ipc.next_cl();
            debug!(
                "ComManager::init()   IPC: {} <-> {}",
                ctx.cl_to_offset(cl_ipc),
                ctx.cl_to_offset(next_cl)
            );

            // Named pipes stuff
            let named_pipes = if ctx.config.com.include_named_pipes {
                let cl_named_pipes_base = next_cl;
                let named_pipes =
                    NamedPipes::from_cl_sync(cl_named_pipes_base, ctx.clone()).unwrap();
                next_cl = named_pipes.next_cl();
                debug!(
                    "ComManager::init()   NamedPipes: {} <-> {}",
                    ctx.cl_to_offset(cl_named_pipes_base),
                    ctx.cl_to_offset(next_cl)
                );
                Some(named_pipes)
            } else {
                None
            };

            ComManager {
                base_cl,
                ipc,
                barrier,
                named_pipes,
            }
        })
    }
}

impl CXLObject for ComManager {
    fn obj_type_id() -> u64 {
        0x_C011
    }
    fn base_cl(&self) -> *mut Cacheline {
        self.base_cl
    }
}
