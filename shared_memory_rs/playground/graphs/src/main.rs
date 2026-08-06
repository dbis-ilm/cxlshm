use clap::Parser;
use graphs::bfs::SharedBfs;
use graphs::utils::{Cli, bfs_host_parallel, bfs_sequential, gen_csr, resolve_threads};
use shm_cxl::core::host::{PeerMachineID, get_machine_id};
use shm_cxl::cxl::PersistantDataStructs;
use shm_cxl::mpi::barrier::barrier_wait_all;
use shm_cxl::utils::{init_n_host_ids, open_test_cxl_dev};
use std::process::exit;
use std::time::{self, Duration};

fn validate(label: &str, got: &[u64], expected: &[u64], nodes: usize) {
    let mut mismatches = 0;
    for i in 0..nodes {
        if got[i] != expected[i] {
            if mismatches < 10 {
                println!("mismatch node {i}: got={} expected={}", got[i], expected[i]);
            }
            mismatches += 1;
        }
    }
    let reached = got.iter().filter(|d| **d != u64::MAX).count();
    println!("[{label}] reached {reached}/{nodes}");
    if mismatches == 0 {
        println!("<<- {label}: matches sequential baseline ->>");
    } else {
        println!("<<- {label} FAIL: {mismatches} mismatches ->>");
    }
}

fn main() {
    let args = Cli::parse();
    println!("Args: {args:?}");

    let csr = gen_csr(args.nodes, args.degree, args.seed);
    println!(
        "Graph: nodes={} edges={} source={}",
        args.nodes,
        csr.col_idx.len(),
        args.source
    );
    let threads = resolve_threads(args.threads);

    if args.num_hosts == 0 {
        let start = time::SystemTime::now();
        let dist = bfs_sequential(&csr, args.source);
        println!("[baseline] {:?}", start.elapsed().unwrap());
        let reached = dist.iter().filter(|d| **d != u64::MAX).count();
        println!("[baseline] reached {reached}/{}", args.nodes);
        exit(0);
    }

    if args.num_hosts == 1 {
        println!("Host-local parallel BFS with {threads} threads");
        let start = time::SystemTime::now();
        let got = bfs_host_parallel(&csr, args.source, threads);
        println!("[host_parallel] {:?}", start.elapsed().unwrap());
        let expected = bfs_sequential(&csr, args.source);
        validate("host_parallel", &got, &expected, args.nodes);
        exit(0);
    }

    let (dev, size) = open_test_cxl_dev();
    init_n_host_ids(dev, args.num_hosts as u16, Some(5000));
    let myid = get_machine_id();
    if myid > 1 {
        std::thread::sleep(Duration::from_millis(50));
    }

    let mut persist: PersistantDataStructs;
    let bfs: SharedBfs;
    if myid == 1 {
        persist = PersistantDataStructs::init(dev, size);
        let (b, offsets) = SharedBfs::create(persist.alloc.as_ref(), &csr, args.source);
        for h in 2..=args.num_hosts {
            persist
                .ipc
                .try_send_to(h as PeerMachineID, &offsets)
                .unwrap();
        }
        bfs = b;
    } else {
        persist = PersistantDataStructs::from_cl_sync(dev);
        let (_, offsets) = persist
            .ipc
            .try_pop_from(1 as PeerMachineID, Some(Duration::from_millis(1000)))
            .unwrap();
        bfs = SharedBfs::attach(&offsets);
    }
    println!("-- init done (host {myid}, {threads} threads) --");

    barrier_wait_all();

    let start = time::SystemTime::now();
    bfs.run(threads);
    println!(
        "[cxl_bfs] host {myid} finished in {:?}",
        start.elapsed().unwrap()
    );

    barrier_wait_all();

    if myid == 1 {
        let shared_dist = bfs.collect_distances();
        let expected = bfs_sequential(&csr, args.source);
        validate("cxl_bfs", &shared_dist, &expected, args.nodes);
        exit(0);
    }
}
