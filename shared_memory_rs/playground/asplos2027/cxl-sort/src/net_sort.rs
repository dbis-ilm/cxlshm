use crate::net::{NetComm, deser_u64, ser_u64};
use crate::utils::par_sort;

// Distributed sample sort over the standard-network engine (works over Ethernet
// and over IP-over-CXL / Hybrid). Rank r starts with a block of the input keys;
// it ends owning the r-th sorted value range, so concatenating ranks 0..p in
// order gives the globally sorted array. The heavy phase is a single all-to-all
// shuffle that moves ~the whole dataset — the bandwidth-bound pattern.
// Host-local sorts run across `threads` threads.
pub fn net_sort(comm: &mut NetComm, keys: &[u64], threads: usize) -> Option<Vec<u64>> {
    let p = comm.nranks;
    let me = comm.rank;

    let local = par_sort(keys.to_vec(), threads);

    // Regular sampling: p evenly spaced samples from the sorted local run.
    let samples: Vec<u64> = if local.is_empty() {
        vec![0u64; p]
    } else {
        (0..p).map(|i| local[i * local.len() / p]).collect()
    };

    // All-gather the samples (send mine to every peer, collect theirs).
    let out = vec![ser_u64(&samples); p];
    let inb = comm.exchange(&out);
    let mut all_samples = samples;
    for j in 0..p {
        if j != me {
            all_samples.extend(deser_u64(&inb[j]));
        }
    }
    all_samples.sort_unstable();

    // p-1 splitters partition the key space into p ranges (rank r owns range r).
    let splitters: Vec<u64> = (1..p).map(|i| all_samples[i * all_samples.len() / p]).collect();

    // Bucket local keys by destination range.
    let mut buckets: Vec<Vec<u64>> = vec![Vec::new(); p];
    for &k in &local {
        let b = splitters.partition_point(|&x| x < k).min(p - 1);
        buckets[b].push(k);
    }

    // All-to-all: bucket j -> rank j; keep our own bucket locally.
    let out2: Vec<Vec<u8>> = buckets.iter().map(|b| ser_u64(b)).collect();
    let inb2 = comm.exchange(&out2);
    let mut mine = std::mem::take(&mut buckets[me]);
    for j in 0..p {
        if j != me {
            mine.extend(deser_u64(&inb2[j]));
        }
    }
    let mine = par_sort(mine, threads);

    // Gather every rank's sorted range to rank 0, in rank order → globally sorted.
    let owned = ser_u64(&mine);
    let parts = comm.gather_to_root(&owned);
    if me == 0 {
        let mut full: Vec<u64> = Vec::new();
        for r in 0..p {
            full.extend(deser_u64(&parts[r]));
        }
        Some(full)
    } else {
        None
    }
}
