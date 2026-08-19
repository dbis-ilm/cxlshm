use clap::{Parser, ValueEnum};
use cxl_kmeans::{KMeansConfig, kmeans, run_synthetic_kmeans_cxl, run_synthetic_kmeans_cxl_ipc, synthetic_blobs};
use shm_cxl::core::host::get_machine_id;
use std::{default, time};

// single host
//  cargo build -p kmeans
// ./target/debug/kmeans --points 256 --dim 2 --k 3 --seed 7

// cxl
// cargo build -p kmeans
// export CXL_MAPOFFSET=0x600000000
// export CXL_MAPSIZE=32G
// ./target/debug/kmeans --points 256 --dim 2 --k 3 --seed 7 --cxl-hosts 2
// ./target/debug/kmeans --points 256 --dim 2 --k 3 --seed 7 --cxl-hosts 3 --cxl-mode shared
// ./target/debug/kmeans --points 256 --dim 2 --k 3 --seed 7 --cxl-hosts 3 --cxl-mode ipc

// ./target/debug/kmeans --points 256 --dim 2 --k 3 --seed 7 --cxl-hosts 3

#[derive(Debug, Clone, Copy, ValueEnum, Default)]
enum CxlMode {
    #[default]
    Shared,
    Ipc,
}

#[derive(Debug, Parser)]
struct Cli {
    #[arg(long, default_value_t = 256)]
    points: usize,

    #[arg(long, default_value_t = 2)]
    dim: usize,

    #[arg(short, long, default_value_t = 3)]
    k: usize,

    #[arg(long, default_value_t = 0)]
    blobs: usize,

    #[arg(long, default_value_t = 0.75)]
    spread: f64,

    #[arg(long, default_value_t = 100)]
    max_iters: usize,

    #[arg(long, default_value_t = 1e-4)]
    tol: f64,

    #[arg(long, default_value_t = 0xC0FFEE)]
    seed: u64,

    #[arg(long, default_value_t = 0)]
    cxl_hosts: u16,

   #[arg(long, value_enum, default_value_t = CxlMode::Shared)]
    cxl_mode: CxlMode,
}

fn main() {
    let args = Cli::parse();
    let blobs = if args.blobs == 0 { args.k } else { args.blobs };

    let config = KMeansConfig {
        k: args.k,
        max_iters: args.max_iters,
        seed: args.seed,
        tol: args.tol,
    };

    if args.cxl_hosts >= 2 {
        let start = time::SystemTime::now();
        let result = match args.cxl_mode {
            CxlMode::Shared => run_synthetic_kmeans_cxl(
                args.points,
                args.dim,
                blobs,
                args.spread,
                &config,
                args.cxl_hosts,
            ),

            CxlMode::Ipc => run_synthetic_kmeans_cxl_ipc(
                args.points,
                args.dim,
                blobs,
                args.spread,
                &config,
                args.cxl_hosts,
            ),
        };

        if get_machine_id() == 1 {
            println!("Args: {args:?}");
            println!(
                "Dataset: points={} dim={} source=<synthetic> mode=<cxl> hosts={}",
                args.points, args.dim, args.cxl_hosts
            );
            println!("[kmeans-cxl] {:?}", start.elapsed().unwrap());
            println!(
                "[kmeans-cxl] converged={} iterations={} inertia={:.6}",
                result.converged, result.iterations, result.inertia
            );

            for (cluster, center) in result.centers.chunks_exact(args.dim).enumerate() {
                println!(
                    "cluster {cluster}: count={} center={center:?}",
                    result.counts[cluster]
                );
            }
        }
    } else {
        let points = synthetic_blobs(args.points, args.dim, blobs, args.spread, args.seed);
        println!("Args: {args:?}");
        println!(
            "Dataset: points={} dim={} source=<synthetic> mode=<single>",
            args.points, args.dim
        );
        let start = time::SystemTime::now();
        let result = kmeans(&points, args.dim, &config);
        println!("[kmeans] {:?}", start.elapsed().unwrap());
        println!(
            "[kmeans] converged={} iterations={} inertia={:.6}",
            result.converged, result.iterations, result.inertia
        );

        for (cluster, center) in result.centers.chunks_exact(args.dim).enumerate() {
            println!(
                "cluster {cluster}: count={} center={center:?}",
                result.counts[cluster]
            );
        }
    }
}
