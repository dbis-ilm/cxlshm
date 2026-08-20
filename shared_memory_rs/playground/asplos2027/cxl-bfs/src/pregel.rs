use crate::primitives::{ShmU64Array, UNVISITED, alloc_cachelines, alloc_u64_region};
use crate::utils::Csr;
use shm_cxl::allocator_api2::alloc::Allocator;
use shm_cxl::com::ipc::CXLIpc;
use shm_cxl::com::mpi::barrier::barrier_wait_all;
use shm_cxl::core::Cacheline;
use shm_cxl::core::host::{PeerMachineID, get_machine_cnt, get_machine_id};
use shm_cxl::utils::timestamps::CxlMetricTimer;
use shm_cxl::utils::timestamps::SpinCounter;

const BATCH: usize = 7;

fn round_up8(x: usize) -> usize {
    x.div_ceil(8) * 8
}

pub struct PregelBfs {
    row_ptr: ShmU64Array,
    col_idx: ShmU64Array,
    sent_matrix: ShmU64Array,
    result: ShmU64Array,
    n: usize,
    nhosts: usize,
    myid: u16,
    source: u64,
    block: usize,
}

unsafe impl Send for PregelBfs {}
unsafe impl Sync for PregelBfs {}

impl PregelBfs {
    pub fn create<A: Allocator>(alloc: &A, csr: &Csr, source: u64) -> (Self, Cacheline) {
        let n = csr.row_ptr.len() - 1;
        let nhosts = get_machine_cnt() as usize;
        assert!(nhosts <= 8, "pregel: sent-matrix row holds at most 8 hosts");

        let row_ptr = ShmU64Array::from_cl(alloc_u64_region(alloc, csr.row_ptr.len()));
        let col_idx = ShmU64Array::from_cl(alloc_u64_region(alloc, csr.col_idx.len().max(1)));
        let sent_matrix = ShmU64Array::from_cl(alloc_cachelines(alloc, nhosts));
        let result = ShmU64Array::from_cl(alloc_u64_region(alloc, n));

        row_ptr.store_slice_flush(&csr.row_ptr);
        col_idx.store_slice_flush(&csr.col_idx);
        sent_matrix.fill_flush(nhosts * 8, 0);
        result.fill_flush(n, UNVISITED);

        let block = round_up8(n.div_ceil(nhosts).max(1));

        let offsets = Cacheline {
            d: [
                row_ptr.offset(),
                col_idx.offset(),
                sent_matrix.offset(),
                result.offset(),
                n as u64,
                source,
                nhosts as u64,
                0,
            ],
        };

        (
            PregelBfs {
                row_ptr,
                col_idx,
                sent_matrix,
                result,
                n,
                nhosts,
                myid: get_machine_id(),
                source,
                block,
            },
            offsets,
        )
    }

    pub fn attach(offsets: &Cacheline) -> Self {
        let n = offsets.d[4] as usize;
        let nhosts = offsets.d[6] as usize;
        PregelBfs {
            row_ptr: ShmU64Array::from_offset(offsets.d[0]),
            col_idx: ShmU64Array::from_offset(offsets.d[1]),
            sent_matrix: ShmU64Array::from_offset(offsets.d[2]),
            result: ShmU64Array::from_offset(offsets.d[3]),
            n,
            nhosts,
            myid: get_machine_id(),
            source: offsets.d[5],
            block: round_up8(n.div_ceil(nhosts).max(1)),
        }
    }

    #[inline]
    fn owner(&self, v: u64) -> usize {
        (v as usize / self.block).min(self.nhosts - 1)
    }

    fn decode_into(cl: &Cacheline, inbox: &mut Vec<u64>) {
        let count = cl.d[0] as usize;
        for i in 0..count {
            inbox.push(cl.d[1 + i]);
        }
    }

    pub fn run(&self, ipc: &mut CXLIpc) {
        let mut wait_spins = SpinCounter::new();
        self.row_ptr.invalidate_range(self.n + 1);
        let m = self.row_ptr.load_local(self.n) as usize;
        self.col_idx.invalidate_range(m.max(1));

        let me = (self.myid - 1) as usize;
        let mut dist = vec![UNVISITED; self.n];
        let mut active: Vec<u64> = Vec::new();
        if self.owner(self.source) == me {
            dist[self.source as usize] = 0;
            active.push(self.source);
        }

        barrier_wait_all();

        let mut superstep = 0u64;
        loop {
            let mut out: Vec<Vec<u64>> = vec![Vec::new(); self.nhosts];
            let mut local_ids: Vec<u64> = Vec::new();
            {
                let _load_timer = CxlMetricTimer::load();
                for &u in &active {
                    let rs = self.row_ptr.load_local(u as usize) as usize;
                    let re = self.row_ptr.load_local(u as usize + 1) as usize;
                    for e in rs..re {
                        let v = self.col_idx.load_local(e);
                        let h = self.owner(v);
                        if h == me {
                            local_ids.push(v);
                        } else {
                            out[h].push(v);
                        }
                    }
                }
            }

            let mut sent_cls = vec![0u64; self.nhosts];
            for h in 0..self.nhosts {
                if h != me {
                    sent_cls[h] = out[h].len().div_ceil(BATCH) as u64;
                }
            }

            sent_cls[me] = local_ids.len() as u64;
            for r in 0..self.nhosts {
                self.sent_matrix.set(me * 8 + r, sent_cls[r]);
            }

            barrier_wait_all();

            let mut global = 0u64;
            let mut expected = 0u64;
            for sender in 0..self.nhosts {
                for r in 0..self.nhosts {
                    let c = self.sent_matrix.get(sender * 8 + r);
                    global += c;
                    if r == me && sender != me {
                        expected += c;
                    }
                }
            }
            if global == 0 {
                break;
            }

            let mut inbox: Vec<u64> = Vec::new();
            let mut recv_count = 0u64;
            for h in 0..self.nhosts {
                if h == me {
                    continue;
                }
                let target = (h + 1) as PeerMachineID;
                let ids = &out[h];
                let mut i = 0;
                while i < ids.len() {
                    let end = (i + BATCH).min(ids.len());
                    let mut cl = Cacheline::empty();
                    cl.d[0] = (end - i) as u64;
                    for k in i..end {
                        cl.d[1 + (k - i)] = ids[k];
                    }
                    while ipc.try_send_to(target, &cl).is_err() {
                        if let Ok(Some((_, rc))) = ipc.try_pop_any() {
                            Self::decode_into(&rc, &mut inbox);
                            recv_count += 1;
                        } else {
                            wait_spins.wait();
                        }
                    }
                    i = end;
                }
            }
            while recv_count < expected {
                match ipc.try_pop_any() {
                    Ok(Some((_, cl))) => {
                        Self::decode_into(&cl, &mut inbox);
                        recv_count += 1;
                    }
                    Ok(None) => wait_spins.wait(),
                    Err(e) => panic!("pregel: ipc error {e}"),
                }
            }

            let mut next_active: Vec<u64> = Vec::new();
            for &v in local_ids.iter().chain(inbox.iter()) {
                if dist[v as usize] == UNVISITED {
                    dist[v as usize] = superstep + 1;
                    next_active.push(v);
                }
            }
            active = next_active;

            barrier_wait_all();
            superstep += 1;
        }

        let lo = me * self.block;
        let hi = ((me + 1) * self.block).min(self.n);
        {
            let _store_timer = CxlMetricTimer::store();
            for v in lo..hi {
                self.result.set(v, dist[v]);
            }
        }
        barrier_wait_all();
    }

    pub fn collect(&self) -> Vec<u64> {
        let _load_timer = CxlMetricTimer::load();
        self.result.invalidate_range(self.n);
        (0..self.n).map(|i| self.result.load_local(i)).collect()
    }
}
