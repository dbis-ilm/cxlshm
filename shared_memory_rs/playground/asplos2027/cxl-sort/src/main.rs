use clap::Parser;
use cxl_sort::bitonic::SharedBitonic;
use cxl_sort::net::{NetComm, infer_rank, parse_peers};
use cxl_sort::net_bitonic::net_bitonic;
use cxl_sort::net_sort::net_sort;
use cxl_sort::pregel_bitonic::PregelBitonic;
use cxl_sort::pregel_sort::PregelSort;
use cxl_sort::sort::SharedSort;
use cxl_sort::utils::{Cli, gen_keys_range, resolve_threads, sort_host_parallel, sort_sequential};
use shm_cxl::com::mpi::barrier::barrier_wait_all;
use shm_cxl::core::host::{PeerMachineID, get_machine_id};
use shm_cxl::cxl::{PersistantDataStructs, cxl_init};
use shm_cxl::utils::timestamps::{print_bench_metrics, reset_bench_metrics};
use std::process::exit;
use std::time::{self, Duration};

fn validate_sorted(label: &str, got: &[u64], expected: &[u64]) {
    let mut mismatches = 0usize;
    if got.len() != expected.len() {
        println!(
            "[{label}] length got {} expected {}",
            got.len(),
            expected.len()
        );
        mismatches += 1;
    }
    let n = got.len().min(expected.len());
    for i in 0..n {
        if got[i] != expected[i] {
            mismatches += 1;
        }
    }
    let sorted = got.windows(2).all(|w| w[0] <= w[1]);
    if mismatches == 0 && sorted {
        println!(
            "<<- {label}: matches sequential baseline ({} keys sorted) ->>",
            got.len()
        );
    } else {
        println!("<<- {label} FAIL: {mismatches} mismatches, sorted={sorted} ->>");
    }
}

fn main() {
    reset_bench_metrics();
    let args = Cli::parse();
    println!("Args: {args:?}");

    let threads = resolve_threads(args.threads);
    let n = args.nodes;
    let seed = args.seed;
    let bitonic = args.algo == "bitonic";
    if !matches!(args.algo.as_str(), "sort" | "bitonic") {
        eprintln!("unknown --algo {} (use sort|bitonic)", args.algo);
        exit(1);
    }

    // ------------------------------------------------------------------ standard network (TCP / MPI-style)
    if args.net {
        let peers = parse_peers(&args.net_peers.clone().expect("--net requires --net-peers"));
        let rank = args
            .net_rank
            .or_else(|| infer_rank(&peers))
            .expect("could not determine rank (set --net-rank or match hostname to --net-peers)");
        let p = peers.len();
        let label = if bitonic { "net_bitonic" } else { "net_sort" };
        // Fixed total dataset (strong scaling): `--nodes` is the total key count,
        // partitioned across ranks (~n/p each).
        let total = n;
        if bitonic && (!p.is_power_of_two() || total % p != 0) {
            eprintln!(
                "bitonic requires a power-of-2 rank count dividing --nodes (got p={p}, n={n})"
            );
            exit(1);
        }
        let block = if bitonic {
            total / p
        } else {
            total.div_ceil(p)
        };
        let lo = (rank * block).min(total);
        let hi = if bitonic {
            (rank + 1) * block
        } else {
            ((rank + 1) * block).min(total)
        };
        let keys = gen_keys_range(seed, lo, hi - lo);
        println!(
            "-- {label} init (rank {rank}/{p}, {} keys/rank, {total} total) --",
            hi - lo
        );
        let mut comm = NetComm::connect(&peers, rank);
        let start = time::SystemTime::now();
        let got = if bitonic {
            net_bitonic(&mut comm, &keys, threads)
        } else {
            net_sort(&mut comm, &keys, threads)
        };
        let kernel = start.elapsed().unwrap();
        println!("[{label}] rank {rank} finished in {:?}", kernel);
        println!("BENCH_KERNEL_NS={}", kernel.as_nanos());
        if let Some(got) = got {
            let expected = sort_sequential(total, seed);
            validate_sorted(label, &got, &expected);
        }
        print_bench_metrics();
        exit(0);
    }

    // ------------------------------------------------------------------ single host
    if args.num_hosts == 0 {
        let start = time::SystemTime::now();
        let _ = sort_sequential(n, seed);
        let kernel = start.elapsed().unwrap();
        println!("[sort_baseline] {n} keys in {:?}", kernel);
        println!("BENCH_KERNEL_NS={}", kernel.as_nanos());
        print_bench_metrics();
        exit(0);
    }

    if args.num_hosts == 1 {
        let start = time::SystemTime::now();
        let got = sort_host_parallel(n, seed, threads);
        let kernel = start.elapsed().unwrap();
        println!("[sort_host_parallel] {n} keys in {:?}", kernel);
        println!("BENCH_KERNEL_NS={}", kernel.as_nanos());
        let expected = sort_sequential(n, seed);
        validate_sorted("sort_host_parallel", &got, &expected);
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

    match (bitonic, args.pregel) {
        // ---- Sample sort, Pregel (bucket shuffle over IPC)
        (false, true) => {
            let s = if myid == 1 {
                let (s, o) = PregelSort::create(persist.alloc.as_ref(), n, seed);
                send_offsets(&mut persist, o);
                s
            } else {
                PregelSort::attach(&recv_offsets(&mut persist))
            };
            println!("-- pregel sort init (host {myid}, {n} keys) --");
            barrier_wait_all();
            let start = time::SystemTime::now();
            s.run(&mut persist.ipc);
            let kernel = start.elapsed().unwrap();
            println!("[pregel_sort] host {myid} finished in {kernel:?}");
            println!("BENCH_KERNEL_NS={}", kernel.as_nanos());
            if myid == 1 {
                let got = s.collect();
                let expected = sort_sequential(n, seed);
                validate_sorted("pregel_sort", &got, &expected);
            }
        }
        // ---- Sample sort, CXL shared memory (shuffle by scanning shared input)
        (false, false) => {
            let s = if myid == 1 {
                let (s, o) = SharedSort::create(persist.alloc.as_ref(), n, seed);
                send_offsets(&mut persist, o);
                s
            } else {
                SharedSort::attach(&recv_offsets(&mut persist))
            };
            println!("-- shared sort init (host {myid}, {n} keys, {threads} threads) --");
            barrier_wait_all();
            let start = time::SystemTime::now();
            s.run(threads);
            let kernel = start.elapsed().unwrap();
            println!("[cxl_sort] host {myid} finished in {kernel:?}");
            println!("BENCH_KERNEL_NS={}", kernel.as_nanos());
            barrier_wait_all();
            if myid == 1 {
                let got = s.collect();
                let expected = sort_sequential(n, seed);
                validate_sorted("cxl_sort", &got, &expected);
            }
        }
        // ---- Bitonic sort, Pregel (block exchange over IPC)
        (true, true) => {
            let s = if myid == 1 {
                let (s, o) = PregelBitonic::create(persist.alloc.as_ref(), n, seed);
                send_offsets(&mut persist, o);
                s
            } else {
                PregelBitonic::attach(&recv_offsets(&mut persist))
            };
            println!("-- pregel bitonic init (host {myid}, {n} keys) --");
            barrier_wait_all();
            let start = time::SystemTime::now();
            s.run(&mut persist.ipc);
            let kernel = start.elapsed().unwrap();
            println!("[pregel_bitonic] host {myid} finished in {kernel:?}");
            println!("BENCH_KERNEL_NS={}", kernel.as_nanos());
            if myid == 1 {
                let got = s.collect();
                let expected = sort_sequential(n, seed);
                validate_sorted("pregel_bitonic", &got, &expected);
            }
        }
        // ---- Bitonic sort, CXL shared memory (block exchange via shared reads)
        (true, false) => {
            let s = if myid == 1 {
                let (s, o) = SharedBitonic::create(persist.alloc.as_ref(), n, seed);
                send_offsets(&mut persist, o);
                s
            } else {
                SharedBitonic::attach(&recv_offsets(&mut persist))
            };
            println!("-- shared bitonic init (host {myid}, {n} keys, {threads} threads) --");
            barrier_wait_all();
            let start = time::SystemTime::now();
            s.run(threads);
            let kernel = start.elapsed().unwrap();
            println!("[cxl_bitonic] host {myid} finished in {kernel:?}");
            println!("BENCH_KERNEL_NS={}", kernel.as_nanos());
            barrier_wait_all();
            if myid == 1 {
                let got = s.collect();
                let expected = sort_sequential(n, seed);
                validate_sorted("cxl_bitonic", &got, &expected);
            }
        }
    }
    print_bench_metrics();
    exit(0);
}
