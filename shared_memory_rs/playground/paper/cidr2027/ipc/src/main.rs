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
use std::ops::Add;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::atomic::{AtomicU64, Ordering};
use std::{thread, time};

fn fmt_bytes(n: u64) -> String {
    let units = ["B", "KB", "MB", "GB", "TB", "PB"];
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u < units.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    format!("{:.1} {}", v, units[u])
}

#[derive(Clone, Debug, Parser)]
pub struct Cli {
    ///
    #[arg(short, long, default_value_t = 0)]
    pub num_hosts: usize,

    /// How many milliseconds between reports
    #[arg(long, default_value_t = 1000)]
    pub report_millis: i64,

    /// How many seconds to run this workload
    #[arg(long, default_value_t = 10)]
    pub timer_seconds: u64,

    ///How many consumer threads should be used
    #[arg(long, default_value_t = 1)]
    pub consumer_threads: usize,

    ///How many producer threads should be used
    #[arg(long, default_value_t = 1)]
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
struct RuntimedataProducer {
    msg_counter: Vec<AtomicU64>,
    spin_counter: Vec<AtomicU64>,
}

#[derive(Default)]
struct RuntimedataConsumer {
    msg_counters: Vec<AtomicU64>,
    spin_empty_counter: Vec<AtomicU64>,
    spin_err_counter: Vec<AtomicU64>,
}

fn dist_buffers_producer(tid: usize, args: &Cli, ipc: &mut CXLIpc, rt: Arc<RuntimedataProducer>) {
    println!("[Producer {tid}] ipc at {:p}", ipc.base_cl);

    let start = time::SystemTime::now();
    let mut i: u64 = 0;
    let mut loop_counter = 0;
    loop {
        // Host IDs start at 1
        for h in 1..=args.num_hosts {
            // Skip send to self
            if h == ipc.ctx.id() {
                continue;
            }
            let target_peer = h as PeerMachineID;
            let msg = Cacheline::from_b0(i as u64);
            loop {
                loop_counter += 1;
                if loop_counter > 1000 {
                    if start.elapsed().unwrap().as_secs() >= args.timer_seconds {
                        let msgs = rt.msg_counter[tid].load(Relaxed);
                        let bytes = msgs * 64;
                        println!(
                            "[Producer {tid}] [{:?}] produced {} msgs ({} -> {}/s) with {} spins",
                            start.elapsed().unwrap(),
                            msgs,
                            fmt_bytes(bytes),
                            fmt_bytes(bytes.div_ceil(args.timer_seconds)),
                            rt.spin_counter[tid].load(Relaxed),
                        );
                        return;
                    }
                    loop_counter = 0;
                }

                let res = ipc.try_send_to(target_peer, &msg);
                if res.is_ok() {
                    rt.msg_counter[tid].fetch_add(1, Relaxed);
                    break;
                }
                rt.spin_counter[tid].fetch_add(1, Relaxed);
            }
            i += 1;
        }
    }
}

fn dist_buffer_consumer(tid: usize, args: &Cli, ipc: &mut CXLIpc, rt: Arc<RuntimedataConsumer>) {
    println!("[Consumer {tid}] ipc at {:p}", ipc.base_cl);
    let start = time::SystemTime::now();
    loop {
        if start.elapsed().unwrap().as_secs() >= args.timer_seconds {
            break;
        }
        let res = ipc.try_pop_any();
        if res.is_ok() {
            let inner = res.unwrap();
            if inner.is_some() {
                let _msg = inner.unwrap();
                rt.msg_counters[tid].fetch_add(1, Ordering::Relaxed);
            } else {
                rt.spin_empty_counter[tid].fetch_add(1, Relaxed);
            }
        } else {
            println!("[Consumer {tid}] try_pop_any error: {:?}", res);
            rt.spin_err_counter[tid].fetch_add(1, Relaxed);
        }
    }
    let msgs = rt.msg_counters[tid].load(Relaxed);
    let bytes = msgs * 64;
    println!(
        "[Consumer {tid}] [{:?}] consumed {} msgs ({} -> {}/s) with {} spins",
        start.elapsed().unwrap(),
        msgs,
        fmt_bytes(bytes),
        fmt_bytes(bytes.div_ceil(args.timer_seconds)),
        rt.spin_empty_counter[tid].load(Relaxed),
    );
}

fn dist_buffers_producer_slice(
    tid: usize,
    args: &Cli,
    ipc: &mut CXLIpc,
    rt: Arc<RuntimedataProducer>,
) {
    println!("[Slice Producer {tid}] ipc at {:p}", ipc.base_cl);

    let mut buf = vec![0u8; args.payload_bytes];
    let start = time::SystemTime::now();
    let mut i: u64 = 0;
    let mut loop_counter = 0;
    loop {
        // Host IDs start at 1
        for h in 1..=args.num_hosts {
            // Skip send to self
            if h == ipc.ctx.id() {
                continue;
            }
            let target_peer = h as PeerMachineID;
            buf[..8].copy_from_slice(&(i as u64).to_le_bytes());
            loop {
                loop_counter += 1;
                if loop_counter > 1000 {
                    if start.elapsed().unwrap().as_secs() >= args.timer_seconds {
                        let msgs = rt.msg_counter[tid].load(Relaxed);
                        // messages * (cachelines per slot * cachline size)
                        let bytes =
                            msgs * ipc.ctx.config.com.ipc_opts.rb_opts.slot_size_cl as u64 * 64;
                        println!(
                            "[Slice Producer {tid}] [{:?}] prodcued {} msgs ({} -> {}/s) with {} spins",
                            start.elapsed().unwrap(),
                            msgs,
                            fmt_bytes(bytes),
                            fmt_bytes(bytes.div_ceil(args.timer_seconds)),
                            rt.spin_counter[tid].load(Relaxed),
                        );
                        return;
                    }
                    loop_counter = 0;
                }

                if ipc.try_send_slice_to(target_peer, &buf).is_ok() {
                    rt.msg_counter[tid].fetch_add(1, Relaxed);
                    break;
                }
                rt.spin_counter[tid].fetch_add(1, Relaxed);
            }
            i += 1;
        }
    }
}

fn dist_buffer_consumer_slice(
    tid: usize,
    args: &Cli,
    ipc: &mut CXLIpc,
    rt: Arc<RuntimedataConsumer>,
) {
    println!("[Slice Consumer {tid}] ipc at {:p}", ipc.base_cl);

    let start = time::SystemTime::now();
    loop {
        if start.elapsed().unwrap().as_secs() >= args.timer_seconds {
            break;
        }
        match ipc.try_pop_any_slice() {
            Ok(Some((_peer_id, _slice))) => {
                rt.msg_counters[tid].fetch_add(1, Ordering::Relaxed);
            }
            Ok(None) => {
                rt.spin_empty_counter[tid].fetch_add(1, Relaxed);
            }
            Err(e) => {
                println!("[Slice Consumer {tid}] try_pop_any_slice error: {e:?}");
                rt.spin_err_counter[tid].fetch_add(1, Relaxed);
            }
        }
    }
    let msgs = rt.msg_counters[tid].load(Relaxed);
    // messages * (cachelines per slot * cachline size)
    let bytes = msgs * ipc.ctx.config.com.ipc_opts.rb_opts.slot_size_cl as u64 * 64;
    println!(
        "[Slice Consumer {tid}] [{:?}] Slice Consumer [{tid}] consumed {} msgs ({} -> {}/s) with {} spins",
        start.elapsed().unwrap(),
        msgs,
        fmt_bytes(bytes),
        fmt_bytes(bytes.div_ceil(args.timer_seconds)),
        rt.spin_empty_counter[tid].load(Relaxed),
    );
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
        "Running... timer_seconds={} msgs per host init={:?}",
        args.timer_seconds, segment.header.init_timestamp
    );

    let d = RuntimedataProducer {
        msg_counter: (0..args.producer_threads)
            .map(|_| AtomicU64::new(0))
            .collect(),
        spin_counter: (0..args.producer_threads)
            .map(|_| AtomicU64::new(0))
            .collect(),
    };
    let rt_prod = Arc::new(d);
    let d = RuntimedataConsumer {
        msg_counters: (0..args.consumer_threads)
            .map(|_| AtomicU64::new(0))
            .collect(),
        spin_empty_counter: (0..args.consumer_threads)
            .map(|_| AtomicU64::new(0))
            .collect(),
        spin_err_counter: (0..args.consumer_threads)
            .map(|_| AtomicU64::new(0))
            .collect(),
    };
    let rt_consumer = Arc::new(d);

    let base_cl = segment.com.ipc.base_cl as u64;

    // Observer thread
    let timer = timer::Timer::new();
    let rt_prod_clone = rt_prod.clone();
    let rt_consumer_clone = rt_consumer.clone();
    let start = time::SystemTime::now();
    let _g = timer.schedule_repeating(chrono::Duration::milliseconds(args.report_millis), move || {

        let mut prod_msg_sum = 0;
        let mut prod_spin_sum = 0;
        for i in 0..args.producer_threads{
            prod_msg_sum = prod_msg_sum.add(rt_prod_clone.msg_counter[i].load(Relaxed));
            prod_spin_sum = prod_spin_sum.add(rt_prod_clone.spin_counter[i].load(Relaxed));
        }

        let mut cons_msg_sum = 0;
        let mut cons_spins = 0;
        let mut cons_spin_err = 0;
        for i in 0..args.consumer_threads{
            cons_msg_sum = cons_msg_sum.add(rt_consumer_clone.msg_counters[i].load(Relaxed));
            cons_spins = cons_spins.add(rt_consumer_clone.spin_empty_counter[i].load(Relaxed));
            cons_spin_err = cons_spin_err.add(rt_consumer_clone.spin_err_counter[i].load(Relaxed));
        }

        let t = time::SystemTime::now()
            .duration_since(start)
            .unwrap();
         let secs = t.as_secs().max(1);
        println!(
            "[{:.3}s] P:{} msgs/s | C:{} msgs/s | prod={} spins/msg={} | consumed={:?} spins/msg={} errors_spins={}",
            t.as_secs_f64(),
            prod_msg_sum.div_ceil(secs),
            cons_msg_sum.div_ceil(secs),
            prod_msg_sum,
            (prod_spin_sum as f64 / prod_msg_sum as f64),
            rt_consumer_clone.msg_counters.iter().map(|x| x.load(Relaxed)).collect::<Vec<_>>(),
            (cons_spins as f64 / cons_msg_sum as f64),
            cons_spin_err,
        );
    });

    let mut threads = vec![];

    // Consumer threads
    println!("Spawning {} consumer threads", args.consumer_threads);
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
    println!("Spawning {} producer threads", args.producer_threads);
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

    for join_handle in threads {
        join_handle.join().unwrap();
    }
}
