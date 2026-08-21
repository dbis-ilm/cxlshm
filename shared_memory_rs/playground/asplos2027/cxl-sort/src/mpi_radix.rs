use crate::radix::{BUCKETS, PASSES, radix_pass_parallel};
use crate::utils::gen_keys_range;
use mpi::Count;
use mpi::datatype::{Partition, PartitionMut};
use mpi::traits::*;
use shm_cxl::utils::timestamps::{IpCxlMetricsGuard, print_bench_metrics_value};
use std::time::{Duration, Instant};

pub struct MpiRadixResult {
    pub rank: usize,
    pub ranks: usize,
    pub kernel: Duration,
    pub sorted: Option<Vec<u64>>,
}

fn displacements(counts: &[Count]) -> Vec<Count> {
    let mut result = Vec::with_capacity(counts.len());
    let mut cursor = 0 as Count;
    for &count in counts {
        result.push(cursor);
        cursor += count;
    }
    result
}

fn rank_range(rank: usize, block: usize, n: usize) -> (usize, usize) {
    ((rank * block).min(n), ((rank + 1) * block).min(n))
}

/// Distributed LSD radix sort following the count/all-gather/redistribute
/// structure of flykokan/parallel-radix-sort's MPI implementation.
pub fn run_mpi_radix(n: usize, seed: u64, threads: usize) -> MpiRadixResult {
    let universe = mpi::initialize().expect("MPI initialize failed");
    let world = universe.world();
    let rank = world.rank() as usize;
    let ranks = world.size() as usize;
    let block = n.div_ceil(ranks).max(1);
    let (owned_begin, owned_end) = rank_range(rank, block, n);

    world.barrier();
    let ip_cxl_metrics = IpCxlMetricsGuard::start();
    let start = Instant::now();
    let mut local = gen_keys_range(seed, owned_begin, owned_end - owned_begin);

    for pass in 0..PASSES {
        let (ordered, histogram) = radix_pass_parallel(&local, pass, threads);
        let local_histogram: Vec<u64> = histogram.iter().map(|&count| count as u64).collect();
        let mut all_histograms = vec![0u64; ranks * BUCKETS];
        world.all_gather_into(&local_histogram[..], &mut all_histograms[..]);

        let mut bucket_start = [0usize; BUCKETS];
        let mut global_cursor = 0usize;
        for bucket in 0..BUCKETS {
            bucket_start[bucket] = global_cursor;
            for sender in 0..ranks {
                global_cursor += all_histograms[sender * BUCKETS + bucket] as usize;
            }
        }
        debug_assert_eq!(global_cursor, n);

        let sender_histogram = &all_histograms[rank * BUCKETS..(rank + 1) * BUCKETS];
        let mut send_buckets = vec![Vec::<u64>::new(); ranks];
        for destination in 0..ranks {
            let (destination_owned_begin, destination_owned_end) =
                rank_range(destination, block, n);
            let mut local_bucket_begin = 0usize;
            for bucket in 0..BUCKETS {
                let preceding_senders: usize = (0..rank)
                    .map(|sender| all_histograms[sender * BUCKETS + bucket] as usize)
                    .sum();
                let global_begin = bucket_start[bucket] + preceding_senders;
                let count = sender_histogram[bucket] as usize;
                let global_end = global_begin + count;
                let copy_begin = global_begin.max(destination_owned_begin);
                let copy_end = global_end.min(destination_owned_end);
                if copy_begin < copy_end {
                    let source_begin = local_bucket_begin + copy_begin - global_begin;
                    send_buckets[destination].extend_from_slice(
                        &ordered[source_begin..source_begin + copy_end - copy_begin],
                    );
                }
                local_bucket_begin += count;
            }
        }

        let send_counts: Vec<Count> = send_buckets
            .iter()
            .map(|bucket| Count::try_from(bucket.len()).expect("MPI send count overflow"))
            .collect();
        let send_displacements = displacements(&send_counts);
        let send_buffer: Vec<u64> = send_buckets.into_iter().flatten().collect();
        let mut receive_counts = vec![0 as Count; ranks];
        world.all_to_all_into(&send_counts[..], &mut receive_counts[..]);
        let receive_displacements = displacements(&receive_counts);
        let receive_len: usize = receive_counts.iter().map(|&count| count as usize).sum();
        let mut receive_buffer = vec![0u64; receive_len];
        {
            let send_partition = Partition::new(&send_buffer[..], send_counts, send_displacements);
            let mut receive_partition = PartitionMut::new(
                &mut receive_buffer[..],
                receive_counts.clone(),
                receive_displacements.clone(),
            );
            world.all_to_all_varcount_into(&send_partition, &mut receive_partition);
        }

        let mut next = vec![0u64; owned_end - owned_begin];
        for sender in 0..ranks {
            let sender_histogram = &all_histograms[sender * BUCKETS..(sender + 1) * BUCKETS];
            let mut receive_cursor = receive_displacements[sender] as usize;
            for bucket in 0..BUCKETS {
                let preceding_senders: usize = (0..sender)
                    .map(|other| all_histograms[other * BUCKETS + bucket] as usize)
                    .sum();
                let global_begin = bucket_start[bucket] + preceding_senders;
                let global_end = global_begin + sender_histogram[bucket] as usize;
                let copy_begin = global_begin.max(owned_begin);
                let copy_end = global_end.min(owned_end);
                if copy_begin < copy_end {
                    let copy_len = copy_end - copy_begin;
                    next[copy_begin - owned_begin..copy_end - owned_begin].copy_from_slice(
                        &receive_buffer[receive_cursor..receive_cursor + copy_len],
                    );
                    receive_cursor += copy_len;
                }
            }
            debug_assert_eq!(
                receive_cursor,
                receive_displacements[sender] as usize + receive_counts[sender] as usize
            );
        }
        local = next;
    }

    world.barrier();
    let kernel = start.elapsed();
    if let Some(metrics) = ip_cxl_metrics.finish() {
        print_bench_metrics_value(metrics);
    }

    let root = world.process_at_rank(0);
    let sorted = if rank == 0 {
        let counts: Vec<Count> = (0..ranks)
            .map(|other| {
                let (begin, end) = rank_range(other, block, n);
                Count::try_from(end - begin).expect("MPI gather count overflow")
            })
            .collect();
        let gather_displacements = displacements(&counts);
        let mut full = vec![0u64; n];
        {
            let mut partition = PartitionMut::new(&mut full[..], counts, gather_displacements);
            root.gather_varcount_into_root(&local[..], &mut partition);
        }
        Some(full)
    } else {
        root.gather_varcount_into(&local[..]);
        None
    };

    MpiRadixResult {
        rank,
        ranks,
        kernel,
        sorted,
    }
}
