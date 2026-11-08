use crate::core::host::{LEADER_ID, PeerID};
use crate::cxl::{Ctx, RuntimeContext};
use crate::cxl_shm::SharedMemSegmentOptions;

pub fn new_ctx_for(machine_id: u16, options: SharedMemSegmentOptions) -> Ctx {
    Ctx::new(RuntimeContext::new(
        options,
        0,
        PeerID::from_machine_id(machine_id),
    ))
}

pub fn new_ctx_leader(options: SharedMemSegmentOptions) -> Ctx {
    new_ctx_for(LEADER_ID as u16, options)
}

/// Keep in mind that `machine_id` is 1 based
pub fn new_ctx_with_default_options_for(machine_id: u16, num_hosts: usize) -> Ctx {
    Ctx::new(RuntimeContext::new(
        SharedMemSegmentOptions::default().with_hosts(num_hosts),
        0,
        PeerID::from_machine_id(machine_id),
    ))
}

pub fn new_ctx_with_default_options_for_leader(num_hosts: usize) -> Ctx {
    new_ctx_with_default_options_for(LEADER_ID as u16, num_hosts)
}
