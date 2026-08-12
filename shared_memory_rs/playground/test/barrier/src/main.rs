use clap::Parser;
use shm_cxl::cxl_v2::{Context, SharedMemSegmentOptions, create_shared_memory_segment};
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

    let cxl_segment = create_shared_memory_segment(
        dev,
        size,
        Context::with_hosts(args.num_hosts),
        SharedMemSegmentOptions::default_ipc_only(),
    );

    // call barrier from two hosts connected via CXL
    // increment local counter for each
    // Check if all agree on the same counter value
    //
    // Problem: apparently some hosts run through the barrier instead of waiting
}
