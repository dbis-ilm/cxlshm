use crate::primitives::{ShmU64Array, UNVISITED, alloc_cachelines, alloc_u64_region};
use crate::utils::Csr;
use shm_cxl::allocator_api2::alloc::Allocator;
use shm_cxl::core::Cacheline;
use shm_cxl::core::host::{get_machine_cnt, get_machine_id};
use shm_cxl::com::mpi::barrier::barrier_wait_all;
use std::sync::atomic::{AtomicU64, Ordering};

fn round_up8(x: usize) -> usize {
    x.div_ceil(8) * 8
}

pub struct CxlBfs<'a> {
    csr: &'a Csr,
    counts: ShmU64Array,
    ids: ShmU64Array,
    active: ShmU64Array,
    result: ShmU64Array,
    dist: Vec<AtomicU64>,
    send_stamp: Vec<u64>,
    n: usize,
    nhosts: usize,
    myid: u16,
    source: u64,
    block: usize,
    buf_cap: usize,
}

unsafe impl Send for CxlBfs<'_> {}
unsafe impl Sync for CxlBfs<'_> {}

impl<'a> CxlBfs<'a> {
    fn layout(n: usize, nhosts: usize) -> (usize, usize) {
        let block = round_up8(n.div_ceil(nhosts).max(1));
        (block, block)
    }

    fn fresh_dist(n: usize, source: u64, owned: bool) -> Vec<AtomicU64> {
        let dist: Vec<AtomicU64> = (0..n).map(|_| AtomicU64::new(UNVISITED)).collect();
        if owned {
            dist[source as usize].store(0, Ordering::Relaxed);
        }
        dist
    }

    pub fn create<A: Allocator>(alloc: &A, csr: &'a Csr, source: u64) -> (Self, Cacheline) {
        let n = csr.row_ptr.len() - 1;
        let nhosts = get_machine_cnt() as usize;
        let (block, buf_cap) = Self::layout(n, nhosts);

        let counts = ShmU64Array::from_cl(alloc_cachelines(alloc, nhosts));
        let ids = ShmU64Array::from_cl(alloc_u64_region(alloc, (nhosts * nhosts * buf_cap).max(1)));
        let active = ShmU64Array::from_cl(alloc_cachelines(alloc, nhosts));
        let result = ShmU64Array::from_cl(alloc_u64_region(alloc, n));

        counts.fill_flush(nhosts * 8, 0);
        active.fill_flush(nhosts * 8, 0);
        result.fill_flush(n, UNVISITED);

        let offsets = Cacheline {
            d: [
                counts.offset(),
                ids.offset(),
                active.offset(),
                result.offset(),
                n as u64,
                source,
                nhosts as u64,
                0,
            ],
        };

        let myid = get_machine_id();
        let me = (myid - 1) as usize;
        let owned = Self::owner_of(source, block, nhosts) == me;

        (
            CxlBfs {
                csr,
                counts,
                ids,
                active,
                result,
                dist: Self::fresh_dist(n, source, owned),
                send_stamp: vec![u64::MAX; n],
                n,
                nhosts,
                myid,
                source,
                block,
                buf_cap,
            },
            offsets,
        )
    }

    pub fn attach(offsets: &Cacheline, csr: &'a Csr) -> Self {
        let n = offsets.d[4] as usize;
        let source = offsets.d[5];
        let nhosts = offsets.d[6] as usize;
        let (block, buf_cap) = Self::layout(n, nhosts);

        let myid = get_machine_id();
        let me = (myid - 1) as usize;
        let owned = Self::owner_of(source, block, nhosts) == me;

        CxlBfs {
            csr,
            counts: ShmU64Array::from_offset(offsets.d[0]),
            ids: ShmU64Array::from_offset(offsets.d[1]),
            active: ShmU64Array::from_offset(offsets.d[2]),
            result: ShmU64Array::from_offset(offsets.d[3]),
            dist: Self::fresh_dist(n, source, owned),
            send_stamp: vec![u64::MAX; n],
            n,
            nhosts,
            myid,
            source,
            block,
            buf_cap,
        }
    }

    #[inline]
    fn owner_of(v: u64, block: usize, nhosts: usize) -> usize {
        (v as usize / block).min(nhosts - 1)
    }

    #[inline]
    fn owner(&self, v: u64) -> usize {
        Self::owner_of(v, self.block, self.nhosts)
    }

    fn expand(&self, frontier: &[u64], level: u64, threads: usize) -> (Vec<u64>, Vec<Vec<u64>>) {
        let nt = threads.max(1);
        let me = (self.myid - 1) as usize;
        let row_ptr = &self.csr.row_ptr;
        let col_idx = &self.csr.col_idx;
        let dist = &self.dist;
        let nhosts = self.nhosts;
        let block = self.block;
        let flen = frontier.len();

        let parts: Vec<(Vec<u64>, Vec<Vec<u64>>)> = std::thread::scope(|s| {
            let mut handles = Vec::with_capacity(nt);
            for t in 0..nt {
                let lo = flen * t / nt;
                let hi = flen * (t + 1) / nt;
                handles.push(s.spawn(move || {
                    let mut local_next: Vec<u64> = Vec::new();
                    let mut out: Vec<Vec<u64>> = vec![Vec::new(); nhosts];
                    for &u in &frontier[lo..hi] {
                        let rs = row_ptr[u as usize] as usize;
                        let re = row_ptr[u as usize + 1] as usize;
                        for e in rs..re {
                            let v = col_idx[e];
                            let o = Self::owner_of(v, block, nhosts);
                            if o == me {
                                if dist[v as usize]
                                    .compare_exchange(
                                        UNVISITED,
                                        level + 1,
                                        Ordering::Relaxed,
                                        Ordering::Relaxed,
                                    )
                                    .is_ok()
                                {
                                    local_next.push(v);
                                }
                            } else {
                                out[o].push(v);
                            }
                        }
                    }
                    (local_next, out)
                }));
            }
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });

        let mut local_next: Vec<u64> = Vec::new();
        let mut out: Vec<Vec<u64>> = vec![Vec::new(); nhosts];
        for (ln, o) in parts {
            local_next.extend(ln);
            for (r, list) in o.into_iter().enumerate() {
                out[r].extend(list);
            }
        }
        (local_next, out)
    }

    pub fn run(&mut self, threads: usize) {
        let me = (self.myid - 1) as usize;
        let lo = me * self.block;
        let hi = ((me + 1) * self.block).min(self.n);

        let mut frontier: Vec<u64> = Vec::new();
        if self.owner(self.source) == me {
            frontier.push(self.source);
        }

        barrier_wait_all();

        let mut level = 0u64;
        loop {
            let (mut next, mut out) = self.expand(&frontier, level, threads);

            for r in 0..self.nhosts {
                if r == me {
                    continue;
                }
                let list = &mut out[r];
                let mut w = 0usize;
                for i in 0..list.len() {
                    let v = list[i];
                    if self.send_stamp[v as usize] != level {
                        self.send_stamp[v as usize] = level;
                        list[w] = v;
                        w += 1;
                    }
                }
                list.truncate(w);
                assert!(w <= self.buf_cap, "send buffer overflow");

                let base = (me * self.nhosts + r) * self.buf_cap;
                for (i, &v) in list.iter().enumerate() {
                    self.ids.store_local(base + i, v);
                }
                self.ids.flush_slice(base, w);
                self.counts.store_local(me * 8 + r, w as u64);
            }
            self.counts.flush_slice(me * 8, self.nhosts);

            barrier_wait_all();

            self.counts.invalidate_range(self.nhosts * 8);
            for s in 0..self.nhosts {
                if s == me {
                    continue;
                }
                let c = self.counts.load_local(s * 8 + me) as usize;
                if c == 0 {
                    continue;
                }
                let base = (s * self.nhosts + me) * self.buf_cap;
                self.ids.invalidate_slice(base, c);
                for i in 0..c {
                    let v = self.ids.load_local(base + i);
                    if self.dist[v as usize]
                        .compare_exchange(
                            UNVISITED,
                            level + 1,
                            Ordering::Relaxed,
                            Ordering::Relaxed,
                        )
                        .is_ok()
                    {
                        next.push(v);
                    }
                }
            }

            self.active.store_local(me * 8, next.len() as u64);
            self.active.flush_slice(me * 8, 1);

            barrier_wait_all();

            self.active.invalidate_range(self.nhosts * 8);
            let mut total = 0u64;
            for h in 0..self.nhosts {
                total += self.active.load_local(h * 8);
            }
            if total == 0 {
                break;
            }

            frontier = next;
            level += 1;
        }

        for v in lo..hi {
            self.result.store_local(v, self.dist[v].load(Ordering::Relaxed));
        }
        self.result.flush_slice(lo, hi - lo);
        barrier_wait_all();
    }

    pub fn collect_distances(&self) -> Vec<u64> {
        self.result.invalidate_range(self.n);
        (0..self.n).map(|i| self.result.load_local(i)).collect()
    }
}
