use crate::core::Cacheline;
use crate::core::com::barrier::CXLBarrier;
use crate::core::com::ipc::{CXLIpc, CXLIpcOptions};
use crate::core::com::pipe::NamedPipes;
use crate::cxl::CXLSharedState;
use crate::cxl::cxl_typed_from_cl_sync;
use crate::cxl::{cxl_new_sized_obj, cxl_typed_get_size_cl};
use crate::cxl_v2::Context;
use log::debug;

// ------------------------------------------------------
// ComOptions
// ------------------------------------------------------

#[derive(Debug, Copy, Clone)]
pub struct ComOptions {
    ipc_opts: CXLIpcOptions,
    include_named_pipes: bool,
}
impl ComOptions {
    pub fn default() -> Self {
        ComOptions {
            ipc_opts: CXLIpcOptions::default(),
            include_named_pipes: false,
        }
    }
    pub fn with_ipc_optins(mut self, ipc_opts: CXLIpcOptions) -> Self {
        self.ipc_opts = ipc_opts;
        self
    }
    pub fn with_named_pipes(mut self) -> Self {
        self.include_named_pipes = true;
        self
    }
}

// ------------------------------------------------------
// ComManager
// ------------------------------------------------------

pub struct ComManager {
    //
    pub base_cl: *mut Cacheline,
    //
    pub options: ComOptions,
    //
    pub ipc: CXLIpc,
    //
    pub barrier: CXLBarrier,
    //
    pub named_pipes: Option<NamedPipes>,
}

impl ComManager {
    pub fn init(
        base_cl: *mut Cacheline,
        options: ComOptions,
        context: &Context,
    ) -> Self {
        // Metadata
        // TODO
        let mut next_cl = base_cl;

        // Barrier
        let cl_barrier = next_cl;
        let barrier = CXLBarrier::init(cl_barrier);
        next_cl = unsafe { next_cl.add(CXLBarrier::required_cxl_shared_state_cachelines_static()) };
        debug!("ComManager::init()   Barrier: {cl_barrier:p} <-> {next_cl:p}");

        // IPC state structure
        let cl_ipc = next_cl;
        let ipc = CXLIpc::init(cl_ipc, context.num_hosts, options.ipc_opts);
        next_cl = unsafe { next_cl.add(ipc.required_cxl_shared_state_cachelines()) };
        debug!("ComManager::init()   IPC: {cl_ipc:p} <-> {next_cl:p}");

        // Named pipes stuff
        let named_pipes = if options.include_named_pipes {
            let cl_named_pipes_base = next_cl;
            let named_pipes = NamedPipes::init(cl_named_pipes_base);
            next_cl = unsafe { next_cl.add(named_pipes.required_cxl_shared_state_cachelines()) };
            debug!("ComManager::init()   NamedPipes: {cl_named_pipes_base:p} <-> {next_cl:p}");
            Some(named_pipes)
        } else {
            None
        };

        let struct_size_cl = (next_cl as u64 - base_cl as u64).div_ceil(64);
        debug!("ComManager::init()   overall size: {struct_size_cl}");

        cxl_new_sized_obj::<ComManager>(base_cl, struct_size_cl);

        ComManager {
            base_cl,
            options,
            ipc,
            barrier,
            named_pipes,
        }
    }

    pub fn from_cl_sync(
        base_cl: *mut Cacheline,
        options: ComOptions,
        context: &Context,
    ) -> Option<Self> {
        cxl_typed_from_cl_sync::<Self>(base_cl, |meta| {

            // Metadata
            // TODO
            let mut next_cl = base_cl;

            let cl_barrier = next_cl;
            let barrier = CXLBarrier::from_cl(cl_barrier).unwrap();
            next_cl =
                unsafe { next_cl.add(barrier.required_cxl_shared_state_cachelines()) };
            debug!(
                "ComManager::from_cl_sync()   Barrier: {cl_barrier:p} <-> {next_cl:p}"
            );

            // IPC state
            let cl_ipc = next_cl;
            let ipc = CXLIpc::from_cl_sync(cl_ipc).unwrap();
            next_cl = unsafe { next_cl.add(ipc.required_cxl_shared_state_cachelines()) };
            debug!("ComManager::from_cl_sync()   IPC: {cl_ipc:p} <-> {next_cl:p}");

            // Named pipes stuff
            let named_pipes = if options.include_named_pipes {
                let cl_named_pipes_base = next_cl;
                let named_pipes = NamedPipes::from_cl_sync(cl_named_pipes_base).unwrap();
                next_cl =
                    unsafe { next_cl.add(named_pipes.required_cxl_shared_state_cachelines()) };
                debug!(
                    "ComManager::from_cl_sync()   NamedPipes: {cl_named_pipes_base:p} <-> {next_cl:p}"
                );
                Some(named_pipes)
            } else {
                None
            };

            ComManager {
                base_cl,
                options,
                ipc,
                barrier,
                named_pipes,
            }
        })
    }
}

impl CXLSharedState for ComManager {
    fn required_cxl_shared_state_cachelines_static() -> usize {
        unimplemented!()
    }
    fn required_cxl_shared_state_cachelines_n(_n: usize) -> usize {
        unimplemented!()
    }
    fn required_cxl_shared_state_cachelines(&self) -> usize {
        cxl_typed_get_size_cl::<ComManager>(self.base_cl) as usize
    }
    fn get_cxl_type_id() -> u64 {
        0x1981
    }
}
