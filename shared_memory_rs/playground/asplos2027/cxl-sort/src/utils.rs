use clap::Parser;

#[derive(Clone, Debug, Parser)]
pub struct Cli {
    /// Number of CXL hosts. Values >= 2 select distributed CXL radix sort.
    #[arg(short, long, default_value_t = 1)]
    pub num_hosts: usize,

    #[arg(short, long, default_value_t = 0)]
    pub threads: usize,

    #[arg(long, default_value_t = 4096)]
    pub nodes: usize,

    #[arg(long, default_value_t = 0xC0FFEE)]
    pub seed: u64,

    /// Select the rsmpi distributed radix-sort backend.
    #[arg(long)]
    pub mpi: bool,
}

pub fn resolve_threads(requested: usize) -> usize {
    if requested != 0 {
        requested
    } else {
        std::thread::available_parallelism()
            .map(|parallelism| parallelism.get())
            .unwrap_or(1)
    }
}

#[inline]
pub fn sort_key_at(index: u64, seed: u64) -> u64 {
    let mut value = index.wrapping_add(seed).wrapping_mul(0x9E3779B97F4A7C15);
    value = (value ^ (value >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94D049BB133111EB);
    value ^ (value >> 31)
}

pub fn gen_keys_range(seed: u64, start: usize, count: usize) -> Vec<u64> {
    (0..count)
        .map(|offset| sort_key_at((start + offset) as u64, seed))
        .collect()
}

pub fn expected_sorted(n: usize, seed: u64) -> Vec<u64> {
    let mut values = gen_keys_range(seed, 0, n);
    values.sort_unstable();
    values
}
