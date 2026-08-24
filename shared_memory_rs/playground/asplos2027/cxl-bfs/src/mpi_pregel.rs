use crate::primitives::UNVISITED;
use crate::utils::Csr;
use mpi::Count;
use mpi::collective::SystemOperation;
use mpi::datatype::{Partition, PartitionMut};
use mpi::traits::*;
use shm_cxl::utils::timestamps::{IpCxlMetricsGuard, print_bench_metrics_value};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const CYCLIC_OWNER_CHUNK: usize = 1024;
const CYCLIC_MIN_AVERAGE_DEGREE: usize = 8;
const EDGES_PER_THREAD: usize = 32768;

pub struct MpiPregelResult {
    pub rank: usize,
    pub ranks: usize,
    pub kernel: Duration,
    pub distances: Option<Vec<u64>>,
}

enum Ownership {
    EdgeBalanced(Vec<usize>),
    Cyclic,
}

impl Ownership {
    fn new(csr: &Csr, ranks: usize) -> Self {
        let n = csr.row_ptr.len() - 1;
        let edges = csr.row_ptr[n] as usize;
        if edges >= n.saturating_mul(CYCLIC_MIN_AVERAGE_DEGREE) {
            return Self::Cyclic;
        }

        let mut cuts = vec![0usize; ranks + 1];
        for rank in 1..ranks {
            let target = (edges * rank / ranks) as u64;
            let vertex = csr.row_ptr.partition_point(|&offset| offset < target);
            cuts[rank] = vertex.div_ceil(8) * 8;
            cuts[rank] = cuts[rank].min(n).max(cuts[rank - 1]);
        }
        cuts[ranks] = n;
        Self::EdgeBalanced(cuts)
    }

    #[inline]
    fn owner(&self, vertex: u64, ranks: usize) -> usize {
        let vertex = vertex as usize;
        match self {
            Self::Cyclic => (vertex / CYCLIC_OWNER_CHUNK) % ranks,
            Self::EdgeBalanced(cuts) => cuts
                .partition_point(|&cut| cut <= vertex)
                .saturating_sub(1)
                .min(ranks - 1),
        }
    }

    fn name(&self) -> &'static str {
        match self {
            Self::EdgeBalanced(_) => "edge-balanced",
            Self::Cyclic => "cyclic-1024",
        }
    }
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

fn expand_parallel(
    csr: &Csr,
    active: &[u64],
    ownership: &Ownership,
    ranks: usize,
    requested_threads: usize,
    sent: &[AtomicBool],
) -> Vec<Vec<u64>> {
    if active.is_empty() {
        return vec![Vec::new(); ranks];
    }
    let edges: usize = active
        .iter()
        .map(|&vertex| (csr.row_ptr[vertex as usize + 1] - csr.row_ptr[vertex as usize]) as usize)
        .sum();
    let threads = requested_threads
        .max(1)
        .min(edges / EDGES_PER_THREAD + 1)
        .min(active.len());
    let chunk = active.len().div_ceil(threads * 4).max(16);
    let cursor = AtomicUsize::new(0);

    let parts: Vec<Vec<Vec<u64>>> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let mut outgoing = vec![Vec::<u64>::new(); ranks];
                    loop {
                        let begin = cursor.fetch_add(chunk, Ordering::Relaxed);
                        if begin >= active.len() {
                            break;
                        }
                        let end = (begin + chunk).min(active.len());
                        for &vertex in &active[begin..end] {
                            let row_begin = csr.row_ptr[vertex as usize] as usize;
                            let row_end = csr.row_ptr[vertex as usize + 1] as usize;
                            for &neighbour in &csr.col_idx[row_begin..row_end] {
                                // A rank only needs to propose a vertex once. The
                                // first proposal is necessarily at its earliest
                                // local superstep; the owner filters duplicates
                                // proposed by other ranks after the exchange.
                                if sent[neighbour as usize]
                                    .compare_exchange(
                                        false,
                                        true,
                                        Ordering::Relaxed,
                                        Ordering::Relaxed,
                                    )
                                    .is_ok()
                                {
                                    outgoing[ownership.owner(neighbour, ranks)].push(neighbour);
                                }
                            }
                        }
                    }
                    outgoing
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect()
    });

    let mut outgoing = vec![Vec::<u64>::new(); ranks];
    for part in parts {
        for (destination, messages) in part.into_iter().enumerate() {
            outgoing[destination].extend(messages);
        }
    }
    outgoing
}

/// Pregel-style level-synchronous BFS over rsmpi. Each superstep expands the
/// rank's active vertices in parallel, gathers the message-count matrix for
/// termination, and exchanges owner-bucketed messages with Alltoallv.
pub fn pregel_bfs_mpi(csr: &Csr, source: u64, requested_threads: usize) -> MpiPregelResult {
    let universe = mpi::initialize().expect("MPI initialize failed");
    let world = universe.world();
    let rank = world.rank() as usize;
    let ranks = world.size() as usize;
    let local_world = world.split_shared(rank as i32);
    let local_ranks = local_world.size().max(1) as usize;
    let available_threads = std::thread::available_parallelism()
        .map(|parallelism| parallelism.get())
        .unwrap_or(1);
    let threads = if requested_threads == 0 {
        available_threads.div_ceil(local_ranks).max(1)
    } else {
        requested_threads.max(1)
    };
    let n = csr.row_ptr.len() - 1;
    let ownership = Ownership::new(csr, ranks);
    if rank == 0 {
        println!(
            "[pregel_mpi] ownership={} threads_per_rank={} local_ranks={}",
            ownership.name(),
            threads,
            local_ranks
        );
    }

    let mut distances = vec![UNVISITED; n];
    // Once this rank has proposed a vertex, proposing it again in a later
    // superstep cannot discover anything new. Atomic claims also deduplicate
    // candidates produced by this rank's worker threads without sorting.
    let sent: Vec<AtomicBool> = (0..n).map(|_| AtomicBool::new(false)).collect();
    sent[source as usize].store(true, Ordering::Relaxed);
    let mut active = Vec::new();
    if ownership.owner(source, ranks) == rank {
        distances[source as usize] = 0;
        active.push(source);
    }

    world.barrier();
    let ip_cxl_metrics = IpCxlMetricsGuard::start();
    let start = Instant::now();
    let mut level = 0u64;
    loop {
        let mut outgoing = expand_parallel(csr, &active, &ownership, ranks, threads, &sent);

        let mut local = std::mem::take(&mut outgoing[rank]);
        local.retain(|&vertex| {
            if distances[vertex as usize] == UNVISITED {
                distances[vertex as usize] = level + 1;
                true
            } else {
                false
            }
        });
        let send_counts: Vec<Count> = outgoing
            .iter()
            .map(|messages| Count::try_from(messages.len()).expect("MPI send count overflow"))
            .collect();
        // One Allgather replaces the old Allreduce(activity) +
        // Alltoall(send_counts) pair. Every rank sees the complete count
        // matrix, so it can both detect termination and derive its receive
        // counts. The diagonal carries local-only activity for termination;
        // self messages have already been handled above and are not sent.
        let mut activity_counts = send_counts.clone();
        activity_counts[rank] =
            Count::try_from(local.len()).expect("MPI local activity count overflow");
        let mut count_matrix = vec![0 as Count; ranks * ranks];
        world.all_gather_into(&activity_counts[..], &mut count_matrix[..]);
        if count_matrix.iter().all(|&count| count == 0) {
            break;
        }
        let has_remote_messages = (0..ranks).any(|source| {
            (0..ranks).any(|destination| {
                source != destination && count_matrix[source * ranks + destination] != 0
            })
        });
        if !has_remote_messages {
            active = local;
            level += 1;
            continue;
        }

        let send_displacements = displacements(&send_counts);
        let send_buffer: Vec<u64> = outgoing.into_iter().flatten().collect();
        let mut receive_counts: Vec<Count> = (0..ranks)
            .map(|source| count_matrix[source * ranks + rank])
            .collect();
        receive_counts[rank] = 0;
        let receive_displacements = displacements(&receive_counts);
        let receive_len: usize = receive_counts.iter().map(|&count| count as usize).sum();
        let mut receive_buffer = vec![0u64; receive_len];
        {
            let send_partition = Partition::new(&send_buffer[..], send_counts, send_displacements);
            let mut receive_partition = PartitionMut::new(
                &mut receive_buffer[..],
                receive_counts,
                receive_displacements,
            );
            world.all_to_all_varcount_into(&send_partition, &mut receive_partition);
        }

        let mut next = local;
        for vertex in receive_buffer {
            if distances[vertex as usize] == UNVISITED {
                distances[vertex as usize] = level + 1;
                next.push(vertex);
            }
        }
        active = next;
        level += 1;
    }
    world.barrier();
    let kernel = start.elapsed();
    if let Some(metrics) = ip_cxl_metrics.finish() {
        print_bench_metrics_value(metrics);
    }

    // Ownership may be cyclic, so reduce sparse per-rank distance vectors
    // rather than assuming each rank owns one contiguous Gatherv slice.
    let root = world.process_at_rank(0);
    let full = if rank == 0 {
        let mut full = vec![UNVISITED; n];
        root.reduce_into_root(&distances[..], &mut full[..], SystemOperation::min());
        Some(full)
    } else {
        root.reduce_into(&distances[..], SystemOperation::min());
        None
    };

    MpiPregelResult {
        rank,
        ranks,
        kernel,
        distances: full,
    }
}
