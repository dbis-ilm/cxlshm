use clap::Parser;
use graphs::bfs::SharedBfs;
use graphs::cohtest::CohTest;
use graphs::cxl_bfs::CxlBfs;
use graphs::net::{NetComm, infer_rank, parse_peers};
use graphs::net_bfs::net_bfs;
use graphs::net_pagerank::net_pagerank;
use graphs::net_bitonic::net_bitonic;
use graphs::net_sort::net_sort;
use graphs::utils::{gen_keys_range, sort_host_parallel, sort_sequential};
use graphs::pagerank::SharedPageRank;
use graphs::pregel::PregelBfs;
use graphs::pregel_pagerank::PregelPageRank;
use graphs::pregel_sssp::PregelSssp;
use graphs::pregel_triangle::PregelTriangle;
use graphs::sssp::SharedSssp;
use graphs::triangle::SharedTriangle;
use graphs::utils::{
    Cli, bfs_host_parallel, bfs_sequential, gen_csr, load_mtx, pagerank_host_parallel,
    pagerank_sequential, resolve_threads, sssp_host_parallel, sssp_sequential,
    triangle_host_parallel, triangle_sequential,
};
use shm_cxl::core::host::{PeerMachineID, get_machine_id};
use shm_cxl::cxl::{PersistantDataStructs, cxl_init};
use shm_cxl::com::mpi::barrier::barrier_wait_all;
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

fn validate_f64(label: &str, got: &[f64], expected: &[f64], nodes: usize) {
    let tol = 1e-6;
    let mut max_abs = 0.0f64;
    let mut max_rel = 0.0f64;
    for i in 0..nodes {
        let a = (got[i] - expected[i]).abs();
        if a > max_abs {
            max_abs = a;
        }
        let r = a / expected[i].abs().max(1e-30);
        if r > max_rel {
            max_rel = r;
        }
    }
    println!("[{label}] max_abs_err={max_abs:.3e} max_rel_err={max_rel:.3e}");
    if max_abs < tol {
        println!("<<- {label}: matches sequential baseline (tol {tol:.0e}) ->>");
    } else {
        println!("<<- {label} FAIL: max_abs_err {max_abs:.3e} > {tol:.0e} ->>");
    }
}

fn validate_scalar(label: &str, got: u64, expected: u64) {
    println!("[{label}] got={got} expected={expected}");
    if got == expected {
        println!("<<- {label}: matches sequential baseline ->>");
    } else {
        println!("<<- {label} FAIL: got {got} != expected {expected} ->>");
    }
}

fn validate_sorted(label: &str, got: &[u64], expected: &[u64]) {
    let mut mismatches = 0usize;
    if got.len() != expected.len() {
        println!("[{label}] length got {} expected {}", got.len(), expected.len());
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
        println!("<<- {label}: matches sequential baseline ({} keys sorted) ->>", got.len());
    } else {
        println!("<<- {label} FAIL: {mismatches} mismatches, sorted={sorted} ->>");
    }
}

fn run_sort(args: &Cli, threads: usize) {
    let n = args.nodes;
    let seed = args.seed;
    let bitonic = args.algo == "bitonic";
    let label = if bitonic { "net_bitonic" } else { "net_sort" };
    if args.net {
        let peers = parse_peers(&args.net_peers.clone().expect("--net requires --net-peers"));
        let rank = args
            .net_rank
            .or_else(|| infer_rank(&peers))
            .expect("could not determine rank (set --net-rank or match hostname to --net-peers)");
        let p = peers.len();
        // Fixed total dataset (strong scaling): `--nodes` is the total key count,
        // partitioned across ranks (~n/p each). Same dataset size for every host
        // count, so distributing it is meant to make the same sort faster.
        let total = n;
        if bitonic && (!p.is_power_of_two() || total % p != 0) {
            eprintln!("bitonic requires a power-of-2 rank count dividing --nodes (got p={p}, n={n})");
            exit(1);
        }
        let block = if bitonic { total / p } else { total.div_ceil(p) };
        let lo = (rank * block).min(total);
        let hi = if bitonic { (rank + 1) * block } else { ((rank + 1) * block).min(total) };
        let keys = gen_keys_range(seed, lo, hi - lo);
        println!("-- {label} init (rank {rank}/{p}, {} keys/rank, {total} total) --", hi - lo);
        let mut comm = NetComm::connect(&peers, rank);
        let start = time::SystemTime::now();
        let got = if bitonic {
            net_bitonic(&mut comm, &keys, threads)
        } else {
            net_sort(&mut comm, &keys, threads)
        };
        println!("[{label}] rank {rank} finished in {:?}", start.elapsed().unwrap());
        if let Some(got) = got {
            let expected = sort_sequential(total, seed);
            validate_sorted(label, &got, &expected);
        }
    } else if args.num_hosts == 0 {
        let start = time::SystemTime::now();
        let _ = sort_sequential(n, seed);
        println!("[sort_baseline] {n} keys in {:?}", start.elapsed().unwrap());
    } else if args.num_hosts == 1 {
        let start = time::SystemTime::now();
        let got = sort_host_parallel(n, seed, threads);
        println!("[sort_host_parallel] {n} keys in {:?}", start.elapsed().unwrap());
        let expected = sort_sequential(n, seed);
        validate_sorted("sort_host_parallel", &got, &expected);
    } else {
        eprintln!("distributed sort with >=2 hosts requires --net");
        exit(1);
    }
}

fn main() {
    let args = Cli::parse();
    println!("Args: {args:?}");

    let threads = resolve_threads(args.threads);

    // Sort works on generated keys, not a graph — dispatch before building any CSR.
    if args.algo == "sort" || args.algo == "bitonic" {
        run_sort(&args, threads);
        exit(0);
    }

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
    println!("Graph: nodes={} edges={}", nodes, csr.col_idx.len());

    let algo = args.algo.as_str();
    if !matches!(algo, "bfs" | "pagerank" | "sssp" | "triangle" | "cohtest") {
        eprintln!("unknown --algo {} (use bfs|pagerank|sssp|triangle|cohtest)", args.algo);
        exit(1);
    }
    if algo == "cohtest" && args.num_hosts < 2 {
        eprintln!("cohtest requires --num-hosts >= 2");
        exit(1);
    }
    let needs_source = algo == "bfs" || algo == "sssp";
    if needs_source && args.source as usize >= nodes {
        eprintln!("source {} out of range", args.source);
        exit(1);
    }

    // ------------------------------------------------------------------ standard network (TCP / MPI-style)
    if args.net {
        if !matches!(algo, "bfs" | "pagerank") {
            eprintln!("--net supports only --algo bfs|pagerank");
            exit(1);
        }
        let peers = parse_peers(&args.net_peers.clone().expect("--net requires --net-peers"));
        let rank = args
            .net_rank
            .or_else(|| infer_rank(&peers))
            .expect("could not determine rank (set --net-rank or match hostname to --net-peers)");
        println!("-- net {} init (rank {rank}/{} peers) --", algo, peers.len());
        let mut comm = NetComm::connect(&peers, rank);
        let start = time::SystemTime::now();
        match algo {
            "pagerank" => {
                let got = net_pagerank(&mut comm, &csr, args.iters, args.damping);
                println!("[net_pagerank] rank {rank} finished in {:?}", start.elapsed().unwrap());
                if let Some(got) = got {
                    let expected = pagerank_sequential(&csr, args.iters, args.damping);
                    validate_f64("net_pagerank", &got, &expected, nodes);
                }
            }
            _ => {
                let got = net_bfs(&mut comm, &csr, args.source);
                println!("[net_bfs] rank {rank} finished in {:?}", start.elapsed().unwrap());
                if let Some(got) = got {
                    let expected = bfs_sequential(&csr, args.source);
                    validate("net_bfs", &got, &expected, nodes);
                }
            }
        }
        exit(0);
    }

    // ------------------------------------------------------------------ single host
    if args.num_hosts == 0 {
        let start = time::SystemTime::now();
        match algo {
            "pagerank" => {
                let _ = pagerank_sequential(&csr, args.iters, args.damping);
                println!("[pr_baseline] {} iters in {:?}", args.iters, start.elapsed().unwrap());
            }
            "sssp" => {
                let dist = sssp_sequential(&csr, args.source);
                let reached = dist.iter().filter(|d| **d != u64::MAX).count();
                println!("[sssp_baseline] {:?} reached {reached}/{nodes}", start.elapsed().unwrap());
            }
            "triangle" => {
                let t = triangle_sequential(&csr);
                println!("[triangle_baseline] {:?} triangles={t}", start.elapsed().unwrap());
            }
            _ => {
                let dist = bfs_sequential(&csr, args.source);
                let reached = dist.iter().filter(|d| **d != u64::MAX).count();
                println!("[baseline] {:?} reached {reached}/{nodes}", start.elapsed().unwrap());
            }
        }
        exit(0);
    }

    if args.num_hosts == 1 {
        let start = time::SystemTime::now();
        match algo {
            "pagerank" => {
                println!("Host-local parallel PageRank ({threads} threads, {} iters)", args.iters);
                let got = pagerank_host_parallel(&csr, args.iters, args.damping, threads);
                println!("[pr_host_parallel] {:?}", start.elapsed().unwrap());
                let expected = pagerank_sequential(&csr, args.iters, args.damping);
                validate_f64("pr_host_parallel", &got, &expected, nodes);
            }
            "sssp" => {
                println!("Host-local parallel SSSP with {threads} threads");
                let got = sssp_host_parallel(&csr, args.source, threads);
                println!("[sssp_host_parallel] {:?}", start.elapsed().unwrap());
                let expected = sssp_sequential(&csr, args.source);
                validate("sssp_host_parallel", &got, &expected, nodes);
            }
            "triangle" => {
                println!("Host-local parallel Triangle Count with {threads} threads");
                let got = triangle_host_parallel(&csr, threads);
                println!("[triangle_host_parallel] {:?}", start.elapsed().unwrap());
                let expected = triangle_sequential(&csr);
                validate_scalar("triangle_host_parallel", got, expected);
            }
            _ => {
                println!("Host-local parallel BFS with {threads} threads");
                let got = bfs_host_parallel(&csr, args.source, threads);
                println!("[host_parallel] {:?}", start.elapsed().unwrap());
                let expected = bfs_sequential(&csr, args.source);
                validate("host_parallel", &got, &expected, nodes);
            }
        }
        exit(0);
    }

    // ------------------------------------------------------------------ multi host (CXL)
    let mut persist: PersistantDataStructs = cxl_init(args.num_hosts as u16);
    let myid = get_machine_id();

    let send_offsets = |persist: &mut PersistantDataStructs, offsets| {
        for h in 2..=args.num_hosts {
            persist.ipc.try_send_to(h as PeerMachineID, &offsets).unwrap();
        }
    };
    let recv_offsets = |persist: &mut PersistantDataStructs| {
        persist
            .ipc
            .try_pop_from(1 as PeerMachineID, Some(Duration::from_secs(5)))
            .unwrap()
            .1
    };

    if algo == "cohtest" {
        let ct = if myid == 1 {
            let (c, o) = CohTest::create(persist.alloc.as_ref());
            send_offsets(&mut persist, o);
            c
        } else {
            CohTest::attach(&recv_offsets(&mut persist))
        };
        let rounds = args.iters.max(1) as u64;
        println!("-- cohtest init (host {myid}, {rounds} rounds) --");
        barrier_wait_all();
        let start = time::SystemTime::now();
        let mism = ct.run(rounds);
        println!("[cohtest] host {myid}: {mism} mismatches over {rounds} rounds in {:?}", start.elapsed().unwrap());
        if mism == 0 {
            println!("<<- cohtest host {myid}: OK (no stale cross-host reads) ->>");
        } else {
            println!("<<- cohtest host {myid} FAIL: {mism} stale/wrong cross-host reads ->>");
        }
        barrier_wait_all();
        exit(0);
    }

    match (algo, args.pregel) {
        // ---- PageRank, Pregel (message passing over IPC)
        ("pagerank", true) => {
            let pr = if myid == 1 {
                let (p, o) = PregelPageRank::create(persist.alloc.as_ref(), &csr);
                send_offsets(&mut persist, o);
                p
            } else {
                PregelPageRank::attach(&recv_offsets(&mut persist))
            };
            println!("-- pregel pagerank init (host {myid}) --");
            barrier_wait_all();
            let start = time::SystemTime::now();
            pr.run(&mut persist.ipc, args.iters, args.damping);
            println!("[pregel_pagerank] host {myid} finished in {:?}", start.elapsed().unwrap());
            if myid == 1 {
                let got = pr.collect();
                let expected = pagerank_sequential(&csr, args.iters, args.damping);
                validate_f64("pregel_pagerank", &got, &expected, nodes);
            }
        }
        // ---- PageRank, shared memory
        ("pagerank", false) => {
            let pr = if myid == 1 {
                let (p, o) = SharedPageRank::create(persist.alloc.as_ref(), &csr);
                send_offsets(&mut persist, o);
                p
            } else {
                SharedPageRank::attach(&recv_offsets(&mut persist))
            };
            println!("-- shared pagerank init (host {myid}, {threads} threads) --");
            barrier_wait_all();
            let start = time::SystemTime::now();
            pr.run(args.iters, args.damping, threads);
            println!("[cxl_pagerank] host {myid} finished in {:?}", start.elapsed().unwrap());
            barrier_wait_all();
            if myid == 1 {
                let got = pr.collect();
                let expected = pagerank_sequential(&csr, args.iters, args.damping);
                validate_f64("cxl_pagerank", &got, &expected, nodes);
            }
        }
        // ---- SSSP, Pregel
        ("sssp", true) => {
            let pg = if myid == 1 {
                let (p, o) = PregelSssp::create(persist.alloc.as_ref(), &csr, args.source);
                send_offsets(&mut persist, o);
                p
            } else {
                PregelSssp::attach(&recv_offsets(&mut persist))
            };
            println!("-- pregel sssp init (host {myid}) --");
            barrier_wait_all();
            let start = time::SystemTime::now();
            pg.run(&mut persist.ipc);
            println!("[pregel_sssp] host {myid} finished in {:?}", start.elapsed().unwrap());
            if myid == 1 {
                let got = pg.collect();
                let expected = sssp_sequential(&csr, args.source);
                validate("pregel_sssp", &got, &expected, nodes);
            }
        }
        // ---- SSSP, shared memory
        ("sssp", false) => {
            let sp = if myid == 1 {
                let (s, o) = SharedSssp::create(persist.alloc.as_ref(), &csr, args.source);
                send_offsets(&mut persist, o);
                s
            } else {
                SharedSssp::attach(&recv_offsets(&mut persist))
            };
            println!("-- shared sssp init (host {myid}, {threads} threads) --");
            barrier_wait_all();
            let start = time::SystemTime::now();
            sp.run(threads);
            println!("[cxl_sssp] host {myid} finished in {:?}", start.elapsed().unwrap());
            barrier_wait_all();
            if myid == 1 {
                let got = sp.collect_distances();
                let expected = sssp_sequential(&csr, args.source);
                validate("cxl_sssp", &got, &expected, nodes);
            }
        }
        // ---- Triangle Count, Pregel
        ("triangle", true) => {
            let tc = if myid == 1 {
                let (t, o) = PregelTriangle::create(persist.alloc.as_ref(), &csr);
                send_offsets(&mut persist, o);
                t
            } else {
                PregelTriangle::attach(&recv_offsets(&mut persist))
            };
            println!("-- pregel triangle init (host {myid}) --");
            barrier_wait_all();
            let start = time::SystemTime::now();
            tc.run(&mut persist.ipc);
            println!("[pregel_triangle] host {myid} finished in {:?}", start.elapsed().unwrap());
            if myid == 1 {
                let got = tc.collect();
                let expected = triangle_sequential(&csr);
                validate_scalar("pregel_triangle", got, expected);
            }
        }
        // ---- Triangle Count, shared memory
        ("triangle", false) => {
            let tc = if myid == 1 {
                let (t, o) = SharedTriangle::create(persist.alloc.as_ref(), &csr);
                send_offsets(&mut persist, o);
                t
            } else {
                SharedTriangle::attach(&recv_offsets(&mut persist))
            };
            println!("-- shared triangle init (host {myid}, {threads} threads) --");
            barrier_wait_all();
            let start = time::SystemTime::now();
            tc.run(threads);
            println!("[cxl_triangle] host {myid} finished in {:?}", start.elapsed().unwrap());
            barrier_wait_all();
            if myid == 1 {
                let got = tc.collect();
                let expected = triangle_sequential(&csr);
                validate_scalar("cxl_triangle", got, expected);
            }
        }
        // ---- BFS, Pregel
        ("bfs", true) => {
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
            println!("[pregel_bfs] host {myid} finished in {:?}", start.elapsed().unwrap());
            if myid == 1 {
                let got = pg.collect();
                let expected = bfs_sequential(&csr, args.source);
                validate("pregel_bfs", &got, &expected, nodes);
            }
        }
        // ---- BFS, partitioned lock-free (topology host-local, CXL only for frontier exchange)
        ("bfs", false) if args.partitioned => {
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
            println!("[cxl_part_bfs] host {myid} finished in {:?}", start.elapsed().unwrap());
            barrier_wait_all();
            if myid == 1 {
                let got = bfs.collect_distances();
                let expected = bfs_sequential(&csr, args.source);
                validate("cxl_part_bfs", &got, &expected, nodes);
            }
        }
        // ---- BFS, shared frontier
        ("bfs", false) => {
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
            println!("[cxl_bfs] host {myid} finished in {:?}", start.elapsed().unwrap());
            barrier_wait_all();
            if myid == 1 {
                let got = bfs.collect_distances();
                let expected = bfs_sequential(&csr, args.source);
                validate("cxl_bfs", &got, &expected, nodes);
            }
        }
        _ => unreachable!(),
    }
    exit(0);
}
