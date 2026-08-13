use std::thread;
use std::time::Duration;

use clap::Parser;
use shm_cxl::core::com::barrier::barrier_wait_all;
use shm_cxl::core::{Cacheline, cxl_read_cacheline_sync, cxl_write_cl_flush};
use shm_cxl::cxl::CXLSharedState;
use shm_cxl::cxl_v2::{RuntimeContext, SharedMemSegmentOptions, create_shared_memory_segment};
use shm_cxl::utils::open_test_cxl_dev;

#[derive(Clone, Debug, Parser)]
pub struct Cli {
    #[arg(short, long, default_value_t = 0)]
    pub num_hosts: usize,
}

fn main() {
    let _ = env_logger::try_init();

    // Init CXL
    let args = Cli::parse();
    println!("Args: {args:?}");

    if args.num_hosts < 2 {
        panic!("Must use at least 2 hosts");
    }

    let (dev, size) = open_test_cxl_dev();

    /*let config = SharedMemSegmentOptions::default_ipc_only(args.num_hosts);
    let cxl_segment = create_shared_memory_segment(dev, size, config);

    let shared_var_cl = unsafe { dev.add(cxl_segment.required_cxl_shared_state_cachelines()) };

    cxl_segment.com.barrier.wait_for_all();
    for i in 0..100 {
        cxl_write_cl_flush(shared_var_cl.add(cxl_segment.id()), &Cacheline::from_b0(i));

        barrier_wait_all();

        let cl = cxl_read_cacheline_sync(addr);
        if cl.d[0] != i {
            panic!("Someone skipped?");
        }

        barrier_wait_all();
    }*/

    // call barrier from two hosts connected via CXL
    // increment local counter for each
    // Check if all agree on the same counter value
    //
    // Problem: apparently some hosts run through the barrier instead of waiting
}
