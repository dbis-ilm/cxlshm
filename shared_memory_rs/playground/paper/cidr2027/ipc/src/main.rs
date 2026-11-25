use clap::Parser;
use shm_cxl::allocator::CXLAllocVariant::NoAlloc;
use shm_cxl::allocator::MemOptions;
use shm_cxl::com::ComOptions;
use shm_cxl::com::ipc::{CXLIpc, CXLIpcOptions};
use shm_cxl::core::host::PeerMachineID;
use shm_cxl::core::{CXLRBParams, Cacheline};
use shm_cxl::create_shared_memory_segment;
use shm_cxl::cxl_shm::SharedMemSegmentOptions;
use shm_cxl::utils::open_test_cxl_dev;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::atomic::{AtomicU64, Ordering};
use std::{thread, time};

#[derive(Clone, Debug, Parser)]
pub struct Cli {
    /// 0 => baseline, n => CXL with 1 Host
    #[arg(short, long, default_value_t = 0)]
    pub num_hosts: usize,

    /// How many messages to send to each host from each host
    #[arg(short, long, default_value_t = 1000)]
    pub msgs: usize,

    ///How many consumer threads should be used
    #[arg(short, long, default_value_t = 1)]
    pub consumer_threads: usize,

    ///How many producer threads should be used
    #[arg(short, long, default_value_t = 1)]
    pub producer_threads: usize,

    ///Use the the slice IPC variant
    #[arg(long, default_value_t = false)]
    pub use_slice_api: bool,

    ///Payload size in bytes for the slice API
    #[arg(long, default_value_t = 64)]
    pub payload_bytes: usize,

    ///How many slots in a ringbuffer
    #[arg(long, default_value_t = 64)]
    pub capacity: usize,
}

#[derive(Default)]
struct Runtimedata {
    msg_counter: AtomicU64,
    spin_counter: AtomicU64,
}

#[derive(Default)]
struct RuntimedataConsumer {
    msg_counters: Vec<AtomicU64>,
    spin_empty_counter: AtomicU64,
    spin_err_counter: AtomicU64,
}

fn dist_buffers_producer(tid: usize, args: &Cli, ipc: &mut CXLIpc, rt: Arc<Runtimedata>) {
    println!("Producer {tid} using ipc at {:p}", ipc.base_cl);

    let start = time::SystemTime::now();
    for i in 0..args.msgs {
        // Host IDs start at 1
        for h in 1..=args.num_hosts {
            // Skip send to self
            if h == ipc.ctx.id() {
                continue;
            }
            let target_peer = h as PeerMachineID;
            let msg = Cacheline::from_b0(i as u64);
            loop {
                let res = ipc.try_send_to(target_peer, &msg);

                if res.is_ok() {
                    rt.msg_counter.fetch_add(1, Relaxed);

                    break;
                }
                rt.spin_counter.fetch_add(1, Relaxed);
            }
        }
    }
    println!(
        "[{:?}] Producer [{tid}] prodcued {} with {} spins",
        start.elapsed().unwrap(),
        rt.msg_counter.load(Relaxed),
        rt.spin_counter.load(Relaxed),
    );
}

fn dist_buffer_consumer(tid: usize, args: &Cli, ipc: &mut CXLIpc, rt: Arc<RuntimedataConsumer>) {
    println!("Consumer {tid} using ipc at {:p}", ipc.base_cl);
    let mut local_msg_counter = 0;
    let msg_target: u64 = args.msgs as u64 * (args.num_hosts - 1) as u64;

    let start = time::SystemTime::now();
    loop {
        let res = ipc.try_pop_any();
        if res.is_ok() {
            let inner = res.unwrap();
            if inner.is_some() {
                let msg = inner.unwrap();
                local_msg_counter += 1;

                let host_id = msg.0.machine_id as usize;

                rt.msg_counters[host_id].fetch_add(1, Ordering::Relaxed);

                let sum: u64 = rt.msg_counters.iter().map(|a| a.load(Relaxed)).sum();
                if sum >= msg_target {
                    println!(
                        "[{:?}] Consumer [{tid}] consumed {} with {} spins",
                        start.elapsed().unwrap(),
                        local_msg_counter,
                        rt.spin_empty_counter.load(Relaxed),
                    );
                    return;
                }
            } else {
                rt.spin_empty_counter.fetch_add(1, Relaxed);
            }
        } else {
            println!("Consumer try_pop_any error: {:?}", res);
            rt.spin_err_counter.fetch_add(1, Relaxed);
        }
    }
}

fn dist_buffers_producer_slice(tid: usize, args: &Cli, ipc: &mut CXLIpc, rt: Arc<Runtimedata>) {
    println!("Slice Producer {tid} using ipc at {:p}", ipc.base_cl);

    let mut buf = vec![0u8; args.payload_bytes];
    let start = time::SystemTime::now();
    for i in 0..args.msgs {
        // Host IDs start at 1
        for h in 1..=args.num_hosts {
            // Skip send to self
            if h == ipc.ctx.id() {
                continue;
            }
            let target_peer = h as PeerMachineID;
            buf[..8].copy_from_slice(&(i as u64).to_le_bytes());
            loop {
                if ipc.try_send_slice_to(target_peer, &buf).is_ok() {
                    rt.msg_counter.fetch_add(1, Relaxed);
                    break;
                }
                rt.spin_counter.fetch_add(1, Relaxed);
            }
        }
    }
    println!(
        "[{:?}] Slice Producer [{tid}] produced {} with {} spins",
        start.elapsed().unwrap(),
        rt.msg_counter.load(Relaxed),
        rt.spin_counter.load(Relaxed),
    );
}

fn dist_buffer_consumer_slice(
    tid: usize,
    args: &Cli,
    ipc: &mut CXLIpc,
    rt: Arc<RuntimedataConsumer>,
) {
    println!("Slice Consumer {tid} using ipc at {:p}", ipc.base_cl);
    let mut local_msg_counter = 0;
    let msg_target: u64 = args.msgs as u64 * (args.num_hosts - 1) as u64;

    let start = time::SystemTime::now();
    loop {
        match ipc.try_pop_any_slice() {
            Ok(Some((peer_id, _slice))) => {
                local_msg_counter += 1;

                let host_id = peer_id.machine_id as usize;
                rt.msg_counters[host_id].fetch_add(1, Ordering::Relaxed);

                let sum: u64 = rt.msg_counters.iter().map(|a| a.load(Relaxed)).sum();
                if sum >= msg_target {
                    println!(
                        "[{:?}] Slice Consumer [{tid}] consumed {} with {} spins",
                        start.elapsed().unwrap(),
                        local_msg_counter,
                        rt.spin_empty_counter.load(Relaxed),
                    );
                    return;
                }
            }
            Ok(None) => {
                rt.spin_empty_counter.fetch_add(1, Relaxed);
            }
            Err(e) => {
                println!("Consumer try_pop_any_slice error: {e:?}");
                rt.spin_err_counter.fetch_add(1, Relaxed);
            }
        }
    }
}

fn main() {
    let args = Cli::parse();
    println!("Args: {args:?}");

    if args.num_hosts < 2 {
        panic!("Must use at least 2 hosts");
    }

    let (dev, size) = open_test_cxl_dev();

    let slot_size_cl = (args.payload_bytes + 64).div_ceil(64).max(2);
    let rb_opts = CXLRBParams::default()
        .with_capacity(args.capacity)
        .with_slot_size_cl(slot_size_cl);
    println!("slot_size_cl={slot_size_cl} ({})", slot_size_cl * 64);
    let ipc_opts = CXLIpcOptions::default().with_ringbuffer_options(rb_opts);
    let com_opts = ComOptions::default().with_ipc_options(ipc_opts);
    let mem_opts = MemOptions::default().with_allocator(NoAlloc);
    let options = SharedMemSegmentOptions::default()
        .with_com_opts(com_opts)
        .with_mem_opts(mem_opts)
        .with_size(size)
        .with_hosts(args.num_hosts);
    let segment = create_shared_memory_segment(dev, options);

    println!(
        "Running... target={} msgs per host init={:?}",
        args.msgs, segment.header.init_timestamp
    );

    let rt_prod = Arc::new(Runtimedata::default());
    let d = RuntimedataConsumer {
        msg_counters: (0..args.num_hosts).map(|_| AtomicU64::new(0)).collect(),
        spin_empty_counter: AtomicU64::new(0),
        spin_err_counter: AtomicU64::new(0),
    };
    let rt_consumer = Arc::new(d);

    let base_cl = segment.com.ipc.base_cl as u64;

    // Observer thread
    let timer = timer::Timer::new();
    let rt_prod_clone = rt_prod.clone();
    let rt_consumer_clone = rt_consumer.clone();
    let start = time::SystemTime::now();
    let _g = timer.schedule_repeating(chrono::Duration::seconds(1), move || {
        let (prod_msg, prod_spins) = (
            rt_prod_clone.msg_counter.load(Relaxed),
            rt_prod_clone.spin_counter.load(Relaxed),
        );

        let cons_spins = rt_consumer_clone.spin_empty_counter.load(Relaxed);
        let cons_msg_sum = rt_consumer_clone
            .msg_counters
            .iter()
            .fold(0, |acc, x| acc + x.load(Relaxed));

        let t = time::SystemTime::now()
            .duration_since(start)
            .unwrap();
         let secs = t.as_secs().max(1);
        println!(
            "[{:?}] P:{} msgs/s | C:{} msgs/s | prod={} spins/msg={} | consumed={:?} spins/msg={} errors_spins={}",
            t.as_micros(),
            prod_msg.div_ceil(secs),
            cons_msg_sum.div_ceil(secs),
            prod_msg,
            (prod_spins as f64 / prod_msg as f64),
            rt_consumer_clone.msg_counters.iter().map(|x| x.load(Relaxed)).collect::<Vec<_>>(),
            (cons_spins as f64 / cons_msg_sum as f64),
            rt_consumer_clone.spin_err_counter.load(Relaxed),
        );
    });

    let mut threads = vec![];

    // Consumer threads
    for i in 0..args.consumer_threads {
        let args2 = args.clone();
        let rt_consumer_clone = rt_consumer.clone();
        let ctx = segment.context.clone();
        threads.push(thread::spawn(move || {
            let mut ipc = CXLIpc::from_cl(base_cl as *mut Cacheline, &ctx);
            if args2.use_slice_api {
                dist_buffer_consumer_slice(i, &args2, &mut ipc, rt_consumer_clone);
            } else {
                dist_buffer_consumer(i, &args2, &mut ipc, rt_consumer_clone);
            }
        }));
    }

    // Producer threads
    for i in 0..args.producer_threads {
        let args2 = args.clone();
        let rt_prod_clone = rt_prod.clone();
        let ctx = segment.context.clone();
        threads.push(thread::spawn(move || {
            let mut ipc = CXLIpc::from_cl(base_cl as *mut Cacheline, &ctx);
            if args2.use_slice_api {
                dist_buffers_producer_slice(i, &args2, &mut ipc, rt_prod_clone);
            } else {
                dist_buffers_producer(i, &args2, &mut ipc, rt_prod_clone);
            }
        }));
    }

    //
    for join_handle in threads {
        join_handle.join().unwrap();
    }
}
