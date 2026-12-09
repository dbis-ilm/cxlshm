use crate::Cacheline;
use crate::core::host::{LEADER_ID, PeerID};
use crate::cxl::{Ctx, RuntimeContext};
use crate::cxl_shm::ENV_VAR_USE_LOCAL_DRAM;
use crate::cxl_shm::SharedMemSegmentOptions;
use crate::utils::{open_test_cxl_dev, open_test_ram_dev};

/// Opens shared memory provider.
/// If `CXL_SHM_USE_LOCAL_DRAM` is set this will use DRAM as backing memory.
/// If `/dev/dax0.0` is present this will use that.
/// Otherwise panics.
pub fn open_test_dev(opts: &SharedMemSegmentOptions) -> (*mut Cacheline, usize) {
    if std::env::var(ENV_VAR_USE_LOCAL_DRAM).is_ok() {
        open_test_ram_dev(opts)
    } else {
        open_test_cxl_dev()
    }
}
pub fn open_test_dev_default_with_size(size: usize) -> (*mut Cacheline, usize) {
    let opts = SharedMemSegmentOptions::default().with_size(size);
    open_test_dev(&opts)
}

pub fn open_test_dev_for_id(
    machine_id: u16,
    opts: &SharedMemSegmentOptions,
) -> (*mut Cacheline, Ctx) {
    let (base, _size) = if std::env::var(ENV_VAR_USE_LOCAL_DRAM).is_ok() {
        open_test_ram_dev(opts)
    } else {
        open_test_cxl_dev()
    };
    let ctx = Ctx::new(RuntimeContext::new(
        opts.clone(),
        base as u64,
        PeerID::from_machine_id(machine_id),
    ));
    (base, ctx)
}
pub fn open_test_dev_for_leader(opts: &SharedMemSegmentOptions) -> (*mut Cacheline, Ctx) {
    open_test_dev_for_id(LEADER_ID as u16, opts)
}
pub fn open_test_dev_for_leader_default_with_size(size: usize) -> (*mut Cacheline, Ctx) {
    let opts = SharedMemSegmentOptions::default().with_size(size);
    open_test_dev_for_id(LEADER_ID as u16, &opts)
}

pub fn thread_ctx_for(machine_id: u16, ctx: &Ctx) -> Ctx {
    Ctx::new(RuntimeContext::new(
        ctx.config,
        ctx.mem_offset,
        PeerID::from_machine_id(machine_id),
    ))
}
