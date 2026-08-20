use crate::primitives::{ShmU64Array, alloc_cachelines, alloc_u64_region};
use crate::utils::{gen_keys_range, par_sort};
use shm_cxl::allocator_api2::alloc::Allocator;
use shm_cxl::com::ipc::CXLIpc;
use shm_cxl::com::mpi::barrier::barrier_wait_all;
use shm_cxl::core::Cacheline;
use shm_cxl::core::host::{PeerMachineID, get_machine_cnt, get_machine_id};
use shm_cxl::utils::timestamps::{CxlMetricTimer, SpinCounter};

/// Keys carried per cacheline: `d[0]` holds the count, `d[1..=count]` the keys.
const BATCH: usize = 7;

fn round_up8(x: usize) -> usize {
    x.div_ceil(8) * 8
}

/// Distributed **sample sort** whose all-to-all bucket shuffle is expressed as
/// explicit message passing over the CXL IPC ring (the Pregel-style analogue of
/// [`crate::sort::SharedSort`], which shuffles via shared-memory scans). Splitter
/// agreement still uses a tiny shared sample matrix; only the bandwidth-heavy
/// key movement goes through IPC. Host 1 assembles the sorted array in
/// [`Self::collect`].
pub struct PregelSort {
    samples: ShmU64Array,
    counts: ShmU64Array,
    sent_matrix: ShmU64Array,
    result: ShmU64Array,
    n: usize,
    nhosts: usize,
    myid: u16,
    seed: u64,
    block: usize,
}

unsafe impl Send for PregelSort {}
unsafe impl Sync for PregelSort {}

impl PregelSort {
    pub fn create<A: Allocator>(alloc: &A, n: usize, seed: u64) -> (Self, Cacheline) {
        let nhosts = get_machine_cnt() as usize;
        assert!(
            nhosts <= 8,
            "pregel sort: per-host rows hold at most 8 hosts"
        );

        let samples = ShmU64Array::from_cl(alloc_cachelines(alloc, nhosts));
        let counts = ShmU64Array::from_cl(alloc_cachelines(alloc, nhosts));
        let sent_matrix = ShmU64Array::from_cl(alloc_cachelines(alloc, nhosts));
        let result = ShmU64Array::from_cl(alloc_u64_region(alloc, n + 8 * nhosts));

        samples.fill_flush(nhosts * 8, 0);
        counts.fill_flush(nhosts * 8, 0);
        sent_matrix.fill_flush(nhosts * 8, 0);

        let offsets = Cacheline {
            d: [
                samples.offset(),
                counts.offset(),
                sent_matrix.offset(),
                result.offset(),
                n as u64,
                nhosts as u64,
                seed,
                0,
            ],
        };

        (
            PregelSort {
                samples,
                counts,
                sent_matrix,
                result,
                n,
                nhosts,
                myid: get_machine_id(),
                seed,
                block: round_up8(n.div_ceil(nhosts).max(1)),
            },
            offsets,
        )
    }

    pub fn attach(offsets: &Cacheline) -> Self {
        let n = offsets.d[4] as usize;
        let nhosts = offsets.d[5] as usize;
        PregelSort {
            samples: ShmU64Array::from_offset(offsets.d[0]),
            counts: ShmU64Array::from_offset(offsets.d[1]),
            sent_matrix: ShmU64Array::from_offset(offsets.d[2]),
            result: ShmU64Array::from_offset(offsets.d[3]),
            n,
            nhosts,
            myid: get_machine_id(),
            seed: offsets.d[6],
            block: round_up8(n.div_ceil(nhosts).max(1)),
        }
    }

    #[inline]
    fn drain(cl: &Cacheline, mine: &mut Vec<u64>) {
        let count = cl.d[0] as usize;
        for k in 0..count {
            mine.push(cl.d[1 + k]);
        }
    }

    pub fn run(&self, ipc: &mut CXLIpc) {
        let mut wait_spins = SpinCounter::new();
        let me = (self.myid - 1) as usize;
        let p = self.nhosts;
        let lo = (me * self.block).min(self.n);
        let hi = ((me + 1) * self.block).min(self.n);

        let local = par_sort(gen_keys_range(self.seed, lo, hi - lo), threads_hint());

        // Splitter agreement via the shared sample matrix (same as SharedSort).
        for k in 0..p {
            let s = if local.is_empty() {
                0
            } else {
                local[k * local.len() / p]
            };
            self.samples.set(me * 8 + k, s);
        }
        barrier_wait_all();
        let mut all: Vec<u64> = Vec::with_capacity(p * p);
        {
            let _load_timer = CxlMetricTimer::load();
            self.samples.invalidate_range(p * 8);
            for h in 0..p {
                for k in 0..p {
                    all.push(self.samples.load_local(h * 8 + k));
                }
            }
        }
        all.sort_unstable();
        let splitters: Vec<u64> = (1..p).map(|i| all[i * all.len() / p]).collect();

        // Bucket local keys by destination host; keep our own bucket.
        let mut out: Vec<Vec<u64>> = vec![Vec::new(); p];
        for &k in &local {
            let b = splitters.partition_point(|&x| x < k).min(p - 1);
            out[b].push(k);
        }
        let mut mine = std::mem::take(&mut out[me]);

        // Publish how many cachelines we send to each peer, so every host learns
        // how many it must receive.
        for h in 0..p {
            let cls = if h == me {
                0
            } else {
                out[h].len().div_ceil(BATCH) as u64
            };
            self.sent_matrix.set(me * 8 + h, cls);
        }
        barrier_wait_all();
        self.sent_matrix.invalidate_range(p * 8);
        let expected: u64 = (0..p)
            .filter(|&s| s != me)
            .map(|s| self.sent_matrix.load_local(s * 8 + me))
            .sum();

        // All-to-all shuffle over IPC: send each peer its bucket, draining any
        // incoming cachelines while we push so the ring never dead-locks.
        let mut recv_count = 0u64;
        for h in 0..p {
            if h == me {
                continue;
            }
            let target = (h + 1) as PeerMachineID;
            let keys = &out[h];
            let mut i = 0;
            while i < keys.len() {
                let end = (i + BATCH).min(keys.len());
                let mut cl = Cacheline::empty();
                cl.d[0] = (end - i) as u64;
                for (slot, k) in (i..end).enumerate() {
                    cl.d[1 + slot] = keys[k];
                }
                while ipc.try_send_to(target, &cl).is_err() {
                    if let Ok(Some((_, rc))) = ipc.try_pop_any() {
                        Self::drain(&rc, &mut mine);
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
                    Self::drain(&cl, &mut mine);
                    recv_count += 1;
                }
                Ok(None) => wait_spins.wait(),
                Err(e) => panic!("pregel sort: ipc error {e}"),
            }
        }

        let mine = par_sort(mine, threads_hint());

        // Publish range length, compute shared 8-aligned displacements, write out.
        self.counts.set(me * 8, mine.len() as u64);
        barrier_wait_all();
        self.counts.invalidate_range(p * 8);
        let lens: Vec<usize> = (0..p)
            .map(|h| self.counts.load_local(h * 8) as usize)
            .collect();
        let displ = aligned_displ(&lens);
        {
            let _store_timer = CxlMetricTimer::store();
            for (i, v) in mine.iter().enumerate() {
                self.result.store_local(displ[me] + i, *v);
            }
            self.result.flush_slice(displ[me], mine.len());
        }
        barrier_wait_all();
    }

    pub fn collect(&self) -> Vec<u64> {
        let _load_timer = CxlMetricTimer::load();
        let p = self.nhosts;
        self.counts.invalidate_range(p * 8);
        let lens: Vec<usize> = (0..p)
            .map(|h| self.counts.load_local(h * 8) as usize)
            .collect();
        let displ = aligned_displ(&lens);
        let total = displ[p - 1] + lens[p - 1];
        self.result.invalidate_range(total.max(1));
        let mut full: Vec<u64> = Vec::with_capacity(self.n);
        for h in 0..p {
            for i in 0..lens[h] {
                full.push(self.result.load_local(displ[h] + i));
            }
        }
        full
    }
}

fn threads_hint() -> usize {
    std::thread::available_parallelism()
        .map(|p| p.get())
        .unwrap_or(1)
}

fn aligned_displ(lens: &[usize]) -> Vec<usize> {
    let mut displ = Vec::with_capacity(lens.len());
    let mut acc = 0usize;
    for &l in lens {
        displ.push(acc);
        acc = round_up8(acc + l);
    }
    displ
}
