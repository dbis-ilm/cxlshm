use crate::net::{NetComm, deser_u64, ser_u64};
use crate::primitives::UNVISITED;
use crate::utils::Csr;

fn round_up8(x: usize) -> usize {
    x.div_ceil(8) * 8
}

// Partitioned, Pregel-style BFS over standard TCP. Topology is host-local (each
// rank has the full CSR); only frontier vertices owned by a peer cross the
// network. Returns the full distance array on rank 0.
pub fn net_bfs(comm: &mut NetComm, csr: &Csr, source: u64) -> Option<Vec<u64>> {
    let n = csr.row_ptr.len() - 1;
    let nranks = comm.nranks;
    let me = comm.rank;
    let block = round_up8(n.div_ceil(nranks).max(1));
    let owner = |v: u64| (v as usize / block).min(nranks - 1);
    let lo = me * block;
    let hi = ((me + 1) * block).min(n);

    let mut dist = vec![UNVISITED; n];
    let mut active: Vec<u64> = Vec::new();
    if owner(source) == me {
        dist[source as usize] = 0;
        active.push(source);
    }

    let mut superstep = 0u64;
    loop {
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

        let activity = local.len() as u64 + out.iter().map(|o| o.len() as u64).sum::<u64>();
        if comm.allgather_u64(activity).iter().sum::<u64>() == 0 {
            break;
        }

        let outb: Vec<Vec<u8>> = out.iter().map(|o| ser_u64(o)).collect();
        let inb = comm.exchange(&outb);

        let mut next: Vec<u64> = Vec::new();
        for &v in &local {
            if dist[v as usize] == UNVISITED {
                dist[v as usize] = superstep + 1;
                next.push(v);
            }
        }
        for j in 0..nranks {
            if j == me {
                continue;
            }
            for v in deser_u64(&inb[j]) {
                if dist[v as usize] == UNVISITED {
                    dist[v as usize] = superstep + 1;
                    next.push(v);
                }
            }
        }
        active = next;
        superstep += 1;
    }

    let owned = ser_u64(&dist[lo..hi]);
    let parts = comm.gather_to_root(&owned);
    if me == 0 {
        let mut full = vec![UNVISITED; n];
        for r in 0..nranks {
            let rlo = r * block;
            for (k, val) in deser_u64(&parts[r]).into_iter().enumerate() {
                if rlo + k < n {
                    full[rlo + k] = val;
                }
            }
        }
        Some(full)
    } else {
        None
    }
}
