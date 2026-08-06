use clap::Parser;
use graphs::bfs::SharedBfs;
use graphs::pregel::PregelBfs;
use graphs::utils::{Cli, bfs_host_parallel, bfs_sequential, gen_csr, load_mtx, resolve_threads};
use shm_cxl::core::host::{PeerMachineID, get_machine_id};
use shm_cxl::cxl::{PersistantDataStructs, cxl_init};
use shm_cxl::mpi::barrier::barrier_wait_all;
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

    let threads = resolve_threads(args.threads);

    let csr = match &args.mtx {
        Some(path) => {
            let start = time::SystemTime::now();
            match load_mtx(path, threads) {
                Ok(csr) => {
                    println!("Loaded {path} in {:?} ({threads} threads)", start.elapsed().unwrap());
                    csr
                }
                Err(e) => {
                    eprintln!("Failed to load {path}: {e}");
                    exit(1);
                }
            }
        }
        None => gen_csr(args.nodes, args.degree, args.seed),
    };
    let nodes = csr.row_ptr.len() - 1;
    println!(
        "Graph: nodes={} edges={} source={}",
        nodes,
        csr.col_idx.len(),
        args.source
    );
    if args.source as usize >= nodes {
        eprintln!("source {} out of range (nodes={nodes})", args.source);
        exit(1);
    }

    if args.num_hosts == 0 {
        let start = time::SystemTime::now();
        let dist = bfs_sequential(&csr, args.source);
        println!("[baseline] {:?}", start.elapsed().unwrap());
        let reached = dist.iter().filter(|d| **d != u64::MAX).count();
        println!("[baseline] reached {reached}/{nodes}");
        exit(0);
    }

    if args.num_hosts == 1 {
        println!("Host-local parallel BFS with {threads} threads");
        let start = time::SystemTime::now();
        let got = bfs_host_parallel(&csr, args.source, threads);
        println!("[host_parallel] {:?}", start.elapsed().unwrap());
        let expected = bfs_sequential(&csr, args.source);
        validate("host_parallel", &got, &expected, nodes);
        exit(0);
    }

    let mut persist: PersistantDataStructs = cxl_init(args.num_hosts as u16, None);
    let myid = get_machine_id();

    if args.pregel {
        let pg: PregelBfs = if myid == 1 {
            let (p, offsets) = PregelBfs::create(persist.alloc.as_ref(), &csr, args.source);
            for h in 2..=args.num_hosts {
                persist
                    .ipc
                    .try_send_to(h as PeerMachineID, &offsets)
                    .unwrap();
            }
            p
        } else {
            let (_, offsets) = persist
                .ipc
                .try_pop_from(1 as PeerMachineID, Some(Duration::from_secs(5)))
                .unwrap();
            PregelBfs::attach(&offsets)
        };
        println!("-- pregel init done (host {myid}) --");

        barrier_wait_all();
        let start = time::SystemTime::now();
        pg.run(&mut persist.ipc);
        println!(
            "[pregel_bfs] host {myid} finished in {:?}",
            start.elapsed().unwrap()
        );

        if myid == 1 {
            let got = pg.collect();
            let expected = bfs_sequential(&csr, args.source);
            validate("pregel_bfs", &got, &expected, nodes);
        }
        exit(0);
    }

    let bfs: SharedBfs;
    if myid == 1 {
        let (b, offsets) = SharedBfs::create(persist.alloc.as_ref(), &csr, args.source);
        for h in 2..=args.num_hosts {
            persist
                .ipc
                .try_send_to(h as PeerMachineID, &offsets)
                .unwrap();
        }
        bfs = b;
    } else {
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
        validate("cxl_bfs", &shared_dist, &expected, nodes);
        exit(0);
    }
}
