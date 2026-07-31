use cidr2027::utils::Cli;
use clap::Parser;
use shm_cxl::core::com::ipc::CXLIpc;
use shm_cxl::core::host::{PeerMachineID, get_machine_id};
use shm_cxl::core::{CXLRingBuffer, Cacheline};
use shm_cxl::cxl::PersistantDataStructs;
use shm_cxl::mpi::barrier_wait_all;
use shm_cxl::utils::init_n_host_ids;
use shm_cxl::utils::open_test_cxl_dev;
use shm_cxl::core::host::set_machine_id;
use std::sync::{Arc, RwLock};
use std::time::Duration;
use std::{thread, time};

// TODO Ringbuffer <HostID, Payload>
// Benchmark der msg/s zeigt?

fn dist_vec() {
    // CXLock<CXLVec>> -> Jeder Host haut 1000 Werte da rein
    //
    // Am Ende checken ob korrekt
}

#[derive(Default)]
struct Runtimedata {
    msg_counter: u64,
    spin_counter: u64,
}

// Jeder Host schickt jedem anderen Host X Werte
// Am Ende checken ob korrekt
fn dist_buffers_producer(args: &Cli, ipc: &mut CXLIpc, rt: Arc<RwLock<Runtimedata>>) {

    let start = time::SystemTime::now();
    for i in 0..args.msgs {
        for h in 1..=args.num_hosts {
            // Skip send to self
            if h as u16 == get_machine_id() {
                continue;
            }
            let target_peer = h as PeerMachineID;
            let msg = Cacheline::from_b0(i as u64);
            loop {
                let res = ipc.try_send_to(target_peer, &msg);
                if res.is_ok() {
                    rt.write().unwrap().msg_counter += 1;
                    break;
                }
                rt.write().unwrap().spin_counter += 1;
                core::hint::spin_loop();
            }
        }
    }
    println!("[{:?}] prodcued {} with {} spins", start.elapsed().unwrap(), rt.read().unwrap().msg_counter, rt.read().unwrap().spin_counter);
}
fn dist_buffer_consumer(args: &Cli, ipc: &mut CXLIpc, rt: Arc<RwLock<Runtimedata>>) {
    let mut per_host_msg_counter = Vec::new();
    for _i in 0..args.num_hosts {
        per_host_msg_counter.push(0);
    }
    let msg_target = args.msgs as u64;

    let start = time::SystemTime::now();
    loop {
        let res = ipc.try_pop_any();
        if res.is_ok() {
            let inner = res.unwrap();
            if inner.is_some() {
                let msg = inner.unwrap();

                let host_id = msg.0.machine_id as usize;
                per_host_msg_counter[host_id] = per_host_msg_counter[host_id] + 1;

                rt.write().unwrap().msg_counter += 1;
                // TODO this should check each host and verify we reached the target
                if rt.read().unwrap().msg_counter >= msg_target {
                    break;
                }
            }
        }
        rt.write().unwrap().spin_counter += 1;
        core::hint::spin_loop();
    }
    println!("[{:?}] consumed {} with {} spins", start.elapsed().unwrap(), rt.read().unwrap().msg_counter, rt.read().unwrap().spin_counter);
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
    let this_machine_id = get_machine_id();
    if this_machine_id == 1 {
        persist = PersistantDataStructs::init(dev, size);
    } else {
        thread::sleep(Duration::from_millis(50));
        persist = PersistantDataStructs::from_cl_sync(dev);
    }
    let base_ptr = persist.ipc.get_base_cl() as u64;

    barrier_wait_all();

    println!("Running... target={} msgs per host", args.msgs);

    let rt_prod = Arc::new(RwLock::new(Runtimedata::default()));
    let rt_consumer = Arc::new(RwLock::new(Runtimedata::default()));

    let args2 = args.clone();
    let rt_consumer_clone = rt_consumer.clone();
    let join_handle = thread::spawn(move || {
        set_machine_id(this_machine_id);
        let mut ipc = CXLIpc::from_cl_sync(base_ptr as *mut Cacheline).unwrap();
        dist_buffer_consumer(&args2, &mut ipc, rt_consumer_clone);
    });

    let timer = timer::Timer::new();
    let rt_prod_clone = rt_prod.clone();
    let start = time::SystemTime::now();
    let _g = timer.schedule_repeating(chrono::Duration::seconds(3), move || {

        let (prod_msg, prod_spins) = (rt_prod_clone.read().unwrap().msg_counter, rt_prod_clone.read().unwrap().spin_counter);
        let (cons_msg, cons_spins) = (rt_consumer.read().unwrap().msg_counter, rt_consumer.read().unwrap().spin_counter);

        let t = time::SystemTime::now().duration_since(start).unwrap().as_micros();
        println!("[{:?}] producer {} {} spins/msg | consumer {} {} spins/msg",
            t,
            prod_msg, (prod_spins as f64 / prod_msg as f64),
            cons_msg, (cons_spins as f64 / cons_msg as f64),
        );
    });

    dist_buffers_producer(&args, &mut persist.ipc, rt_prod);

    join_handle.join().unwrap();

    println!("Done");
}
