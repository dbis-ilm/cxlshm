use cidr2027::utils::Cli;
use clap::Parser;
use shm_cxl::core::com::ipc::CXLIpc;
use shm_cxl::core::host::{PeerMachineID, get_machine_id};
use shm_cxl::core::{CXLRingBuffer, Cacheline};
use shm_cxl::cxl::PersistantDataStructs;
use shm_cxl::mpi::barrier_wait_all;
use shm_cxl::utils::init_n_host_ids;
use shm_cxl::utils::open_test_cxl_dev;
use std::thread;

// TODO Ringbuffer <HostID, Payload>
// Benchmark der msg/s zeigt?

fn dist_vec() {
    // CXLock<CXLVec>> -> Jeder Host haut 1000 Werte da rein
    //
    // Am Ende checken ob korrekt
}

// Jeder Host schickt jedem anderen Host X Werte
// Am Ende checken ob korrekt
fn dist_buffers_producer(args: &Cli, ipc: &mut CXLIpc) {
    let mut spin_counter = 0;
    for i in 0..args.msgs {
        for h in 1..=args.num_hosts {
            let target_peer = h as PeerMachineID;
            let msg = Cacheline::from_b0(i as u64);
            loop {
                let res = ipc.try_send_to(target_peer, &msg);
                if res.is_ok() {
                    break;
                }
                spin_counter += 1;
                core::hint::spin_loop();
            }
        }
    }
    println!("prodcued {} with {spin_counter} spins", args.msgs);
}
fn dist_buffer_consumer(args: &Cli, ipc: &mut CXLIpc) {
    let mut spin_counter = 0;
    let mut per_host_msg_counter = Vec::new();
    for _i in 0..args.num_hosts {
        per_host_msg_counter.push(0);
    }
    let msg_target = args.msgs * args.num_hosts;
    let mut msg_counter = 0;

    loop {
        let res = ipc.try_pop_any();
        if res.is_ok() {
            let msg = res.unwrap().unwrap();

            let host_id = msg.0.machine_id as usize;
            per_host_msg_counter[host_id] = per_host_msg_counter[host_id] + 1;

            msg_counter += 1;
            if msg_counter == msg_target {
                break;
            }
        }
        spin_counter += 1;
        core::hint::spin_loop();
    }
    println!("consumed {} with {spin_counter} spins", args.msgs);
}

fn main() {
    let args = Cli::parse();
    println!("Args: {args:?}");

    let (dev, size) = open_test_cxl_dev();
    if args.num_hosts < 2 {
        panic!("Must use at least 2 hosts");
    }
    init_n_host_ids(dev, args.num_hosts as u16, Some(5000));

    let mut persist: PersistantDataStructs;
    if get_machine_id() == 1 {
        persist = PersistantDataStructs::init(dev, size);
    } else {
        //delay others to sync inits but not master
        std::thread::sleep(std::time::Duration::from_millis(50));
        persist = PersistantDataStructs::from_cl_sync(dev);
    }
    let base_ptr = persist.ipc.get_base_cl() as u64;

    barrier_wait_all();

    let args2 = args.clone();
    let join_handle = thread::spawn(move || {
        let mut ipc = CXLIpc::from_cl_sync(base_ptr as *mut Cacheline).unwrap();
        dist_buffer_consumer(&args2, &mut ipc);
    });
    dist_buffers_producer(&args, &mut persist.ipc);

    join_handle.join().unwrap();
}
