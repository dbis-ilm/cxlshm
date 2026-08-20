use crate::primitives::{ShmU64Array, alloc_cachelines, alloc_u64_region};
use crate::utils::{gen_keys_range, par_sort};
use shm_cxl::allocator_api2::alloc::Allocator;
use shm_cxl::com::mpi::barrier::barrier_wait_all;
use shm_cxl::core::Cacheline;
use shm_cxl::core::host::{get_machine_cnt, get_machine_id};
use shm_cxl::utils::timestamps::CxlMetricTimer;

fn round_up8(x: usize) -> usize {
    x.div_ceil(8) * 8
}

/// Distributed **sample sort** whose data movement rides on CXL shared memory
/// (the analogue of [`crate::net_sort::net_sort`], which uses TCP). Every host
/// owns a cacheline-aligned block of the global key space, publishes its sorted
/// block plus regular samples into shared memory, and then re-reads the whole
/// shared input to pull the keys that fall in its own splitter range — the
/// bandwidth-bound all-to-all, expressed as a shared-memory scan. Concatenating
/// the per-host sorted ranges (in host order) yields the globally sorted array,
/// which host 1 assembles in [`Self::collect`].
///
/// Shared regions:
///   * `input`   (n)      — each host writes its own block; everyone scans it all
///   * `output`  (n+8p)   — sorted ranges, written at 8-aligned displacements
///   * `samples` (p cls)  — host `h` publishes its `p` samples in cacheline `h`
///   * `counts`  (p cls)  — host `h` publishes its final range length in slot `h*8`
pub struct SharedSort {
    input: ShmU64Array,
    output: ShmU64Array,
    samples: ShmU64Array,
    counts: ShmU64Array,
    n: usize,
    nhosts: usize,
    myid: u16,
    seed: u64,
    block: usize,
}

unsafe impl Send for SharedSort {}
unsafe impl Sync for SharedSort {}

impl SharedSort {
    pub fn create<A: Allocator>(alloc: &A, n: usize, seed: u64) -> (Self, Cacheline) {
        let nhosts = get_machine_cnt() as usize;
        assert!(
            nhosts <= 8,
            "sample sort: sample/counts rows hold at most 8 hosts"
        );

        let input = ShmU64Array::from_cl(alloc_u64_region(alloc, n.max(1)));
        // Output is written at 8-aligned displacements, which can leave up to 7
        // slots of padding per host boundary — over-allocate to cover it.
        let output = ShmU64Array::from_cl(alloc_u64_region(alloc, n + 8 * nhosts));
        let samples = ShmU64Array::from_cl(alloc_cachelines(alloc, nhosts));
        let counts = ShmU64Array::from_cl(alloc_cachelines(alloc, nhosts));

        input.fill_flush(n.max(1), 0);
        samples.fill_flush(nhosts * 8, 0);
        counts.fill_flush(nhosts * 8, 0);

        let offsets = Cacheline {
            d: [
                input.offset(),
                output.offset(),
                samples.offset(),
                counts.offset(),
                n as u64,
                nhosts as u64,
                seed,
                0,
            ],
        };

        (
            SharedSort {
                input,
                output,
                samples,
                counts,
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
        SharedSort {
            input: ShmU64Array::from_offset(offsets.d[0]),
            output: ShmU64Array::from_offset(offsets.d[1]),
            samples: ShmU64Array::from_offset(offsets.d[2]),
            counts: ShmU64Array::from_offset(offsets.d[3]),
            n,
            nhosts,
            myid: get_machine_id(),
            seed: offsets.d[6],
            block: round_up8(n.div_ceil(nhosts).max(1)),
        }
    }

    pub fn run(&self, threads: usize) {
        let me = (self.myid - 1) as usize;
        let p = self.nhosts;
        let lo = (me * self.block).min(self.n);
        let hi = ((me + 1) * self.block).min(self.n);

        // 1. Generate + sort this host's block and publish it into shared `input`.
        let local = par_sort(gen_keys_range(self.seed, lo, hi - lo), threads);
        {
            let _store_timer = CxlMetricTimer::store();
            for (i, v) in local.iter().enumerate() {
                self.input.store_local(lo + i, *v);
            }
            self.input.flush_slice(lo, hi - lo);
        }

        // 2. Regular sampling: p evenly spaced samples from the sorted block.
        for k in 0..p {
            let s = if local.is_empty() {
                0
            } else {
                local[k * local.len() / p]
            };
            self.samples.set(me * 8 + k, s);
        }
        barrier_wait_all();

        // 3. All hosts read every sample and derive the same p-1 splitters.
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

        // 4. Shuffle: scan the whole shared input and keep the keys this host owns.
        let mut mine: Vec<u64> = Vec::new();
        {
            let _load_timer = CxlMetricTimer::load();
            self.input.invalidate_range(self.n);
            for i in 0..self.n {
                let k = self.input.load_local(i);
                let b = splitters.partition_point(|&x| x < k).min(p - 1);
                if b == me {
                    mine.push(k);
                }
            }
        }
        let mine = par_sort(mine, threads);

        // 5. Publish this host's range length, then everyone computes the shared,
        //    8-aligned output displacements (padding keeps host boundaries off a
        //    shared cacheline, so per-host writes never race).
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
                self.output.store_local(displ[me] + i, *v);
            }
            self.output.flush_slice(displ[me], mine.len());
        }
        barrier_wait_all();
    }

    /// Assemble the globally sorted array on host 1 by concatenating the per-host
    /// sorted ranges (skipping the alignment padding between them).
    pub fn collect(&self) -> Vec<u64> {
        let _load_timer = CxlMetricTimer::load();
        let p = self.nhosts;
        self.counts.invalidate_range(p * 8);
        let lens: Vec<usize> = (0..p)
            .map(|h| self.counts.load_local(h * 8) as usize)
            .collect();
        let displ = aligned_displ(&lens);
        let total = displ[p - 1] + lens[p - 1];
        self.output.invalidate_range(total.max(1));
        let mut full: Vec<u64> = Vec::with_capacity(self.n);
        for h in 0..p {
            for i in 0..lens[h] {
                full.push(self.output.load_local(displ[h] + i));
            }
        }
        full
    }
}

/// Exclusive prefix sum of `lens`, each start rounded up to a multiple of 8 so
/// adjacent hosts never share an output cacheline.
fn aligned_displ(lens: &[usize]) -> Vec<usize> {
    let mut displ = Vec::with_capacity(lens.len());
    let mut acc = 0usize;
    for &l in lens {
        displ.push(acc);
        acc = round_up8(acc + l);
    }
    displ
}
