use cidr2027::utils::Cli;
use clap::Parser;
use shm_cxl::core::{CXLRingBuffer, Cacheline};
use shm_cxl::core::host::{PeerMachineID, get_machine_id, set_machine_cnt, set_machine_id};
use shm_cxl::mpi::barrier_wait_all;
use shm_cxl::utils::init_n_host_ids;
use shm_cxl::utils::open_test_cxl_dev;
use shm_cxl::cxl::PersistantDataStructs;

// TODO Ringbuffer <HostID, Payload>
// Benchmark der msg/s zeigt?

fn dist_vec() {
    // CXLock<CXLVec>> -> Jeder Host haut 1000 Werte da rein
    //
    // Am Ende checken ob korrekt
}

fn dist_buffers(args: &Cli, pds: &mut PersistantDataStructs) {
    // Jeder Host schickt jedem anderen Host 1000 Werte
    //
    // Am Ende checken ob korrekt
    for i in 0..args.msgs {
        for h in 1..=args.num_hosts {
            let target_peer = h as PeerMachineID;
            pds.ipc.try_send_to(target_peer, &Cacheline::from_b0(i as u64)).unwrap();
        }
    }
}

fn main() {
    let args = Cli::parse();
    println!("Args: {args:?}");

    let (dev, size) = open_test_cxl_dev();
    if args.num_hosts > 1 {
        init_n_host_ids(dev, args.num_hosts as u16, Some(5000));
    } else {
        // set dummy
        set_machine_id(1);
        set_machine_cnt(1);
    };
    let myid = get_machine_id();

    barrier_wait_all();

    let mut persist: PersistantDataStructs;
    if myid == 1 {
        persist = PersistantDataStructs::init(dev, size);

        //CXLRingBuffer::init(base_cl)
    }
    else {
        //delay others to sync inits but not master
        std::thread::sleep(std::time::Duration::from_millis(50));
        persist = PersistantDataStructs::from_cl_sync(dev);
    }

    dist_buffers(&args, &mut persist);
}
