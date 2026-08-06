use crate::frontier::SharedFrontier;
use crate::primitives::{
    HostSharedLock, ShmU64Array, UNVISITED, alloc_u64_region, filter_unvisited,
};
use crate::utils::Csr;
use shm_cxl::allocator_api2::alloc::Allocator;
use shm_cxl::core::Cacheline;
use shm_cxl::core::host::{get_machine_cnt, get_machine_id, set_machine_cnt, set_machine_id};
use shm_cxl::mpi::barrier::barrier_wait_all;
use std::sync::Arc;
use std::sync::atomic::Ordering;

const CHUNK: usize = 512;

pub struct SharedBfs {
    frontier: SharedFrontier,
    dist: ShmU64Array,
    row_ptr: ShmU64Array,
    col_idx: ShmU64Array,
    n: usize,
    myid: u16,
    nhosts: u16,
}

unsafe impl Send for SharedBfs {}
unsafe impl Sync for SharedBfs {}

impl SharedBfs {
    pub fn create<A: Allocator>(alloc: &A, csr: &Csr, source: u64) -> (Self, Cacheline) {
        let n = csr.row_ptr.len() - 1;
        let nhosts = get_machine_cnt() as usize;

        let ctrl = ShmU64Array::from_cl(alloc_u64_region(alloc, 8));
        let a = ShmU64Array::from_cl(alloc_u64_region(alloc, n.max(1)));
        let b = ShmU64Array::from_cl(alloc_u64_region(alloc, n.max(1)));
        let dist = ShmU64Array::from_cl(alloc_u64_region(alloc, n));
        let row_ptr = ShmU64Array::from_cl(alloc_u64_region(alloc, csr.row_ptr.len()));
        let col_idx = ShmU64Array::from_cl(alloc_u64_region(alloc, csr.col_idx.len().max(1)));

        let lock_base = crate::primitives::alloc_cachelines(
            alloc,
            crate::primitives::CxlBakeryLock::required_cachelines(nhosts),
        );
        let lock = Arc::new(HostSharedLock::init_shared(lock_base, nhosts));

        row_ptr.store_slice_flush(&csr.row_ptr);
        col_idx.store_slice_flush(&csr.col_idx);
        dist.fill_flush(n, UNVISITED);
        dist.set(source as usize, 0);

        let offsets = Cacheline {
            d: [
                ctrl.offset(),
                dist.offset(),
                a.offset(),
                b.offset(),
                row_ptr.offset(),
                col_idx.offset(),
                Cacheline::ptr_to_offset(lock_base),
                0,
            ],
        };

        let frontier = SharedFrontier::new(ctrl, a, b, lock);
        frontier.seed(&[source], n);

        (
            SharedBfs {
                frontier,
                dist,
                row_ptr,
                col_idx,
                n,
                myid: get_machine_id(),
                nhosts: get_machine_cnt(),
            },
            offsets,
        )
    }

    pub fn attach(offsets: &Cacheline) -> Self {
        let nhosts = get_machine_cnt() as usize;
        let ctrl = ShmU64Array::from_offset(offsets.d[0]);
        let dist = ShmU64Array::from_offset(offsets.d[1]);
        let a = ShmU64Array::from_offset(offsets.d[2]);
        let b = ShmU64Array::from_offset(offsets.d[3]);
        let row_ptr = ShmU64Array::from_offset(offsets.d[4]);
        let col_idx = ShmU64Array::from_offset(offsets.d[5]);
        let lock = Arc::new(HostSharedLock::attach(
            Cacheline::ptr_from_offset(offsets.d[6]),
            nhosts,
        ));

        let frontier = SharedFrontier::new(ctrl, a, b, lock);
        let n = frontier.n();

        SharedBfs {
            frontier,
            dist,
            row_ptr,
            col_idx,
            n,
            myid: get_machine_id(),
            nhosts: get_machine_cnt(),
        }
    }

    fn worker(&self) {
        let cur = self.frontier.current();
        let next = self.frontier.next();
        let dist_ptr = self.dist.as_ptr();
        let col_ptr = self.col_idx.as_ptr();

        let mut discovered: Vec<u64> = Vec::new();
        let mut candidates: Vec<u64> = Vec::new();

        while let Some((start, end)) = self.frontier.claim_chunk(CHUNK) {
            for idx in start..end {
                let node = cur.load_local(idx) as usize;
                let new_dist = self.dist.load_local(node) + 1;
                let rs = self.row_ptr.load_local(node) as usize;
                let re = self.row_ptr.load_local(node + 1) as usize;

                candidates.clear();
                filter_unvisited(dist_ptr, unsafe { col_ptr.add(rs) }, re - rs, &mut candidates);

                for nb in &candidates {
                    if self
                        .dist
                        .atomic(*nb as usize)
                        .compare_exchange(UNVISITED, new_dist, Ordering::Relaxed, Ordering::Relaxed)
                        .is_ok()
                    {
                        discovered.push(*nb);
                    }
                }
            }
        }

        if !discovered.is_empty() {
            let base = self.frontier.reserve_next(discovered.len());
            for (k, v) in discovered.iter().enumerate() {
                next.store_local(base + k, *v);
            }
        }
    }

    pub fn run(&self, threads: usize) {
        self.row_ptr.invalidate_range(self.n + 1);
        let m = self.row_ptr.load_local(self.n) as usize;
        self.col_idx.invalidate_range(m.max(1));
        barrier_wait_all();

        loop {
            let cur_len = self.frontier.cur_len();
            if cur_len == 0 {
                break;
            }

            self.dist.invalidate_range(self.n);
            self.frontier.current().invalidate_range(cur_len as usize);

            let myid = self.myid;
            let nhosts = self.nhosts;
            std::thread::scope(|s| {
                for _ in 0..threads.max(1) {
                    s.spawn(move || {
                        set_machine_id(myid);
                        set_machine_cnt(nhosts);
                        self.worker();
                    });
                }
            });

            let produced = self.frontier.next_len();
            self.frontier.next().flush_range(produced as usize);
            self.dist.flush_range(self.n);

            barrier_wait_all();
            if self.myid == 1 {
                self.frontier.advance_level();
            }
            barrier_wait_all();
        }
    }

    pub fn collect_distances(&self) -> Vec<u64> {
        self.dist.invalidate_range(self.n);
        (0..self.n).map(|i| self.dist.load_local(i)).collect()
    }
}
