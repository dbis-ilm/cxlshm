use clap::Parser;
use dimes2026::baseline::SimpleHashJoin;
use dimes2026::cxl::CXLHashJoin;
use dimes2026::utils::{get_build_table_simple,get_probe_table_simple,Cli, HashJoinRunner, RowID};
use shm_cxl::l1_api::cxl_allocs::bitmap::CXLBitMapAlloc;
use shm_cxl::l1_api::mm_alloc_cxl::CXL_ALLOC_MIN_SIZE;
use shm_cxl::utils::open_test_cxl_dev;

fn main() {
    let args = Cli::parse();

    let build_table = get_build_table_simple();
    let probe_table = get_probe_table_simple();

    let res: Box<dyn Iterator<Item = (RowID, RowID)>> = match args.num_hosts {
        0 => SimpleHashJoin::new(args).run_hj(&build_table, &probe_table),
        _ => {
            let (mem,size) = open_test_cxl_dev();
            let cxl_alloc = CXLBitMapAlloc::try_new(mem, CXL_ALLOC_MIN_SIZE, size, 1).unwrap();
            CXLHashJoin::new(args, mem, cxl_alloc).run_hj(&build_table, &probe_table)
        },
    };
    for i in res {
        println!("{i:?}");
    }
}
