use clap::Parser;
use cxl_bfs::bfs::SharedBfs;
use cxl_bfs::cxl_bfs::CxlBfs;
use cxl_bfs::pregel::PregelBfs;
use cxl_bfs::utils::{
    Cli, Csr, bfs_host_parallel, bfs_sequential, gen_csr, load_mtx, resolve_threads,
};
use shm_cxl::com::mpi::barrier::barrier_wait_all;
use shm_cxl::core::host::{PeerMachineID, get_machine_id};
use shm_cxl::cxl::{PersistantDataStructs, cxl_init};
use shm_cxl::utils::timestamps::{print_bench_metrics, reset_bench_metrics};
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

/// rsmpi (MPI) BFS engine. Compiled in only with `--features mpi`; ranks are
/// provided by the MPI launcher, and only rank 0 gets the assembled distances.
#[cfg(feature = "mpi")]
fn run_mpi(csr: &Csr, args: &Cli, nodes: usize) {
    println!("-- mpi bfs init (rank/size from MPI launcher) --");
    let start = time::SystemTime::now();
    if let Some(got) = cxl_bfs::net_bfs_mpi::net_bfs_mpi(csr, args.source) {
        let kernel = start.elapsed().unwrap();
        println!("[mpi_bfs] rank 0 finished in {:?}", kernel);
        println!("BENCH_KERNEL_NS={}", kernel.as_nanos());
        let expected = bfs_sequential(csr, args.source);
        validate("mpi_bfs", &got, &expected, nodes);
    }
}

#[cfg(not(feature = "mpi"))]
fn run_mpi(_csr: &Csr, _args: &Cli, _nodes: usize) {
    eprintln!(
        "--mpi requires building cxl-bfs with `--features mpi` (needs an MPI toolchain / rsmpi)"
    );
    exit(1);
}

fn main() {
    reset_bench_metrics();
    let args = Cli::parse();
    println!("Args: {args:?}");

    let threads = resolve_threads(args.threads);

    let csr = match &args.mtx {
        Some(path) => {
            let start = time::SystemTime::now();
            match load_mtx(path, threads) {
                Ok(csr) => {
                    println!(
                        "Loaded {path} in {:?} ({threads} threads)",
                        start.elapsed().unwrap()
                    );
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
    println!("Graph: nodes={} edges={}", nodes, csr.col_idx.len());

    if args.source as usize >= nodes {
        eprintln!("source {} out of range", args.source);
        exit(1);
    }

    // ------------------------------------------------------------------ rsmpi (MPI) engine
    if args.mpi {
        run_mpi(&csr, &args, nodes);
        print_bench_metrics();
        exit(0);
    }

    // ------------------------------------------------------------------ single host
    if args.num_hosts == 0 {
        let start = time::SystemTime::now();
        let dist = bfs_sequential(&csr, args.source);
        let reached = dist.iter().filter(|d| **d != u64::MAX).count();
        let kernel = start.elapsed().unwrap();
        println!("[baseline] {:?} reached {reached}/{nodes}", kernel);
        println!("BENCH_KERNEL_NS={}", kernel.as_nanos());
        print_bench_metrics();
        exit(0);
    }

    if args.num_hosts == 1 {
        println!("Host-local parallel BFS with {threads} threads");
        let start = time::SystemTime::now();
        let got = bfs_host_parallel(&csr, args.source, threads);
        let kernel = start.elapsed().unwrap();
        println!("[host_parallel] {:?}", kernel);
        println!("BENCH_KERNEL_NS={}", kernel.as_nanos());
        let expected = bfs_sequential(&csr, args.source);
        validate("host_parallel", &got, &expected, nodes);
        print_bench_metrics();
        exit(0);
    }

    // ------------------------------------------------------------------ multi host (CXL)
    let mut persist: PersistantDataStructs = cxl_init(args.num_hosts as u16);
    let myid = get_machine_id();

    let send_offsets = |persist: &mut PersistantDataStructs, offsets| {
        for h in 2..=args.num_hosts {
            persist
                .ipc
                .try_send_to(h as PeerMachineID, &offsets)
                .unwrap();
        }
    };
    // Host 1 copies the whole input into CXL memory before publishing the
    // offsets, which takes tens of seconds on the larger inputs -- peers have
    // to wait that out. The benchmark harness bounds the run from outside.
    let recv_offsets = |persist: &mut PersistantDataStructs| {
        persist
            .ipc
            .try_pop_from(1 as PeerMachineID, Some(Duration::from_secs(600)))
            .unwrap()
            .1
    };

    if args.pregel {
        // ---- BFS, Pregel (message passing over IPC)
        let pg = if myid == 1 {
            let (p, o) = PregelBfs::create(persist.alloc.as_ref(), &csr, args.source);
            send_offsets(&mut persist, o);
            p
        } else {
            PregelBfs::attach(&recv_offsets(&mut persist))
        };
        println!("-- pregel bfs init (host {myid}) --");
        barrier_wait_all();
        let start = time::SystemTime::now();
        pg.run(&mut persist.ipc);
        let kernel = start.elapsed().unwrap();
        println!("[pregel_bfs] host {myid} finished in {kernel:?}");
        println!("BENCH_KERNEL_NS={}", kernel.as_nanos());
        if myid == 1 {
            let got = pg.collect();
            let expected = bfs_sequential(&csr, args.source);
            validate("pregel_bfs", &got, &expected, nodes);
        }
    } else if args.partitioned {
        // ---- BFS, partitioned lock-free (topology host-local, CXL only for frontier exchange)
        let mut bfs = if myid == 1 {
            let (b, o) = CxlBfs::create(persist.alloc.as_ref(), &csr, args.source);
            send_offsets(&mut persist, o);
            b
        } else {
            CxlBfs::attach(&recv_offsets(&mut persist), &csr)
        };
        println!("-- partitioned bfs init (host {myid}, {threads} threads) --");
        barrier_wait_all();
        let start = time::SystemTime::now();
        bfs.run(threads);
        let kernel = start.elapsed().unwrap();
        println!("[cxl_part_bfs] host {myid} finished in {kernel:?}");
        println!("BENCH_KERNEL_NS={}", kernel.as_nanos());
        barrier_wait_all();
        if myid == 1 {
            let got = bfs.collect_distances();
            let expected = bfs_sequential(&csr, args.source);
            validate("cxl_part_bfs", &got, &expected, nodes);
        }
    } else {
        // ---- BFS, shared frontier
        let bfs = if myid == 1 {
            let (b, o) = SharedBfs::create(persist.alloc.as_ref(), &csr, args.source);
            send_offsets(&mut persist, o);
            b
        } else {
            SharedBfs::attach(&recv_offsets(&mut persist))
        };
        println!("-- shared bfs init (host {myid}, {threads} threads) --");
        barrier_wait_all();
        let start = time::SystemTime::now();
        bfs.run(threads);
        let kernel = start.elapsed().unwrap();
        println!("[cxl_bfs] host {myid} finished in {kernel:?}");
        println!("BENCH_KERNEL_NS={}", kernel.as_nanos());
        barrier_wait_all();
        if myid == 1 {
            let got = bfs.collect_distances();
            let expected = bfs_sequential(&csr, args.source);
            validate("cxl_bfs", &got, &expected, nodes);
        }
    }
    print_bench_metrics();
    exit(0);
}
