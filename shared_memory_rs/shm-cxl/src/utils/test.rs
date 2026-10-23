use crate::core::host::PeerID;
use crate::cxl_v2::{Ctx, RuntimeContext, SharedMemSegmentOptions};

pub fn ctx_for(machine_id: u16, num_hosts: usize) -> Ctx {
    Ctx::new(RuntimeContext::new(
        SharedMemSegmentOptions::default().with_hosts(num_hosts),
        0,
        PeerID::from_machine_id(machine_id),
    ))
}
