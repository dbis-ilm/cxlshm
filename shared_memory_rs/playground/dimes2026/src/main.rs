use clap::Parser;
use dimes2026::baseline::SimpleHashJoin;
use dimes2026::cxl::CXLHashJoin;
use dimes2026::utils::{
    Cli, HashJoinRunner, RowID, get_build_table_simple, get_probe_table_simple,
};
use shm_cxl::l1_api::cxl::PersistantDataStructs;
use shm_cxl::utils::{init_n_host_ids, open_test_cxl_dev};

/*
 let mut threads = vec![];
 for c in [1, 23] {
     //spawn thread + ping pong
     threads.push(thread::spawn(move || {
         // CASE A (static shm_cxl::Communication::get_or_create....
         //let mut myc = shm_cxl::Communication::get_or_create_pipe(c).unwrap()

         //Case B
         let mut myc = named_pipes.get_or_create_pipe(c).unwrap();

         for n in 0..64 {
             myc.try_push(&Cacheline::from_b0(c + n)).unwrap();
             let r = myc.try_pop().unwrap();
             assert_eq!(c + n, r.d[0]);
         }
         for n in 0..64 {
             loop {
                 if myc.try_push(&Cacheline::from_b0(c + n)).is_ok() {
                     break;
                 }
             }
             let r = loop {
                 match myc.try_pop() {
                     Ok(cl) => break cl,
                     Err(_) => continue,
                 }
             };
             assert_eq!(c + n, r.d[0]);
         }
     }));
     //thread::sleep(time::Duration::from_millis(100));
 }
 for i in threads {
     i.join().unwrap();
 }
 */

fn main() {
    let args = Cli::parse();
    println!("Args: {args:?}");

    let build_table = get_build_table_simple();
    let probe_table = get_probe_table_simple();

    let res: Box<dyn Iterator<Item = (RowID, RowID)>> = match args.num_hosts {
        0 => SimpleHashJoin::new(args).run_hj(&build_table, &probe_table),
        _ => {
            let (dev, size) = open_test_cxl_dev();
            let myid = if args.num_hosts > 1 {
                init_n_host_ids(dev, args.num_hosts as u16, Some(5000))
            } else {
                0
            };
            std::thread::sleep(std::time::Duration::from_millis(50 * (myid as u64)));

            let persist: PersistantDataStructs;
            if myid == 0 {
                persist = PersistantDataStructs::init(dev, size);
            } else {
                persist = PersistantDataStructs::from_cl(dev);
            }

            let named_pipes = persist.named_pipes;
            let barrier = persist.barrier;
            let cxl_alloc = persist.alloc;
            println!("init done");

            if args.num_hosts > 1 {
                std::thread::sleep(std::time::Duration::from_millis(1000 + 5 * (myid as u64)));
                println!("done sleeping");
                barrier.waitfor(args.num_hosts as u16);
            }

            CXLHashJoin::new(args, dev, cxl_alloc).run_hj(&build_table, &probe_table)
        }
    };
    for i in res {
        println!("{i:?}");
    }
}
