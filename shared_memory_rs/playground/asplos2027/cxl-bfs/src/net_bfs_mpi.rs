use crate::primitives::UNVISITED;
use crate::utils::Csr;
use mpi::Count;
use mpi::collective::SystemOperation;
use mpi::datatype::{Partition, PartitionMut};
use mpi::traits::*;

fn round_up8(x: usize) -> usize {
    x.div_ceil(8) * 8
}

/// Exclusive prefix sum of `counts` -> displacements (as required by the MPI
/// `*v` collectives).
fn displs_from_counts(counts: &[Count]) -> Vec<Count> {
    let mut displs = Vec::with_capacity(counts.len());
    let mut acc = 0;
    for &c in counts {
        displs.push(acc);
        acc += c;
    }
    displs
}

/// Partitioned, Pregel-style BFS built on **rsmpi** (MPI) instead of the bespoke
/// TCP `NetComm`. Topology is host-local (every rank holds the full CSR); only
/// frontier vertices owned by a peer cross the wire. This is the direct MPI
/// analogue of [`crate::net_bfs::net_bfs`]:
///
///   * per-superstep global termination  -> `MPI_Allreduce` (`SystemOperation::sum`)
///   * owner-bucketed frontier exchange   -> `MPI_Alltoall` (counts) + `MPI_Alltoallv` (vertices)
///   * final distance collection on rank 0 -> `MPI_Gatherv`
///
/// Rank and size come from the MPI launcher, so run it under
/// `mpirun -n <P> ./cxl-bfs --mpi ...` (no `--net-peers` needed). Returns the
/// full distance array on rank 0 and `None` on every other rank.
pub fn net_bfs_mpi(csr: &Csr, source: u64) -> Option<Vec<u64>> {
    let universe = mpi::initialize().expect("MPI initialize failed");
    let world = universe.world();
    let me = world.rank() as usize;
    let nranks = world.size() as usize;

    let n = csr.row_ptr.len() - 1;
    let block = round_up8(n.div_ceil(nranks).max(1));
    let owner = |v: u64| (v as usize / block).min(nranks - 1);
    let lo = (me * block).min(n);
    let hi = ((me + 1) * block).min(n);

    let mut dist = vec![UNVISITED; n];
    let mut active: Vec<u64> = Vec::new();
    if owner(source) == me {
        dist[source as usize] = 0;
        active.push(source);
    }

    let mut superstep = 0u64;
    loop {
        // Expand the local frontier, bucketing each discovered neighbour by owner.
        let mut out: Vec<Vec<u64>> = vec![Vec::new(); nranks];
        let mut local: Vec<u64> = Vec::new();
        for &u in &active {
            let rs = csr.row_ptr[u as usize] as usize;
            let re = csr.row_ptr[u as usize + 1] as usize;
            for e in rs..re {
                let v = csr.col_idx[e];
                let h = owner(v);
                if h == me {
                    local.push(v);
                } else {
                    out[h].push(v);
                }
            }
        }

        // Global termination: stop once no rank has any pending work.
        let activity = local.len() as u64 + out.iter().map(|o| o.len() as u64).sum::<u64>();
        let mut global = 0u64;
        world.all_reduce_into(&activity, &mut global, SystemOperation::sum());
        if global == 0 {
            break;
        }

        // Variable-size all-to-all of the owner-bucketed vertices. First swap the
        // per-peer counts (fixed-size Alltoall), then the payload (Alltoallv).
        let send_counts: Vec<Count> = out.iter().map(|o| o.len() as Count).collect();
        let send_displs = displs_from_counts(&send_counts);
        let mut send_buf: Vec<u64> = Vec::with_capacity(send_buf_len(&send_counts));
        for o in &out {
            send_buf.extend_from_slice(o);
        }

        let mut recv_counts = vec![0 as Count; nranks];
        world.all_to_all_into(&send_counts[..], &mut recv_counts[..]);
        let recv_displs = displs_from_counts(&recv_counts);
        let recv_total: usize = recv_counts.iter().map(|c| *c as usize).sum();
        let mut recv_buf = vec![0u64; recv_total];

        {
            let send_part = Partition::new(&send_buf[..], send_counts, send_displs);
            let mut recv_part = PartitionMut::new(&mut recv_buf[..], recv_counts, recv_displs);
            world.all_to_all_varcount_into(&send_part, &mut recv_part);
        }

        // Settle newly reached vertices this rank owns (its own neighbours plus
        // the ones peers forwarded to it).
        let mut next: Vec<u64> = Vec::new();
        for &v in local.iter().chain(recv_buf.iter()) {
            if dist[v as usize] == UNVISITED {
                dist[v as usize] = superstep + 1;
                next.push(v);
            }
        }
        active = next;
        superstep += 1;
    }

    // Collect each rank's owned distance block onto rank 0 (Gatherv). The blocks
    // tile [0, n) in rank order, so the gathered buffer is already vertex-ordered.
    let owned = &dist[lo..hi];
    let root = world.process_at_rank(0);
    if me == 0 {
        let counts: Vec<Count> = (0..nranks)
            .map(|r| {
                let rlo = (r * block).min(n);
                let rhi = ((r + 1) * block).min(n);
                (rhi - rlo) as Count
            })
            .collect();
        let displs = displs_from_counts(&counts);
        let mut full = vec![UNVISITED; n];
        {
            let mut part = PartitionMut::new(&mut full[..], counts, displs);
            root.gather_varcount_into_root(owned, &mut part);
        }
        Some(full)
    } else {
        root.gather_varcount_into(owned);
        None
    }
}

fn send_buf_len(counts: &[Count]) -> usize {
    counts.iter().map(|c| *c as usize).sum()
}
