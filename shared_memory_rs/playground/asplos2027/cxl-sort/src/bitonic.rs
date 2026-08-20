use crate::primitives::{ShmU64Array, alloc_u64_region};
use crate::utils::{gen_keys_range, merge_keep, par_sort};
use shm_cxl::allocator_api2::alloc::Allocator;
use shm_cxl::com::mpi::barrier::barrier_wait_all;
use shm_cxl::core::Cacheline;
use shm_cxl::core::host::{get_machine_cnt, get_machine_id};
use shm_cxl::utils::timestamps::CxlMetricTimer;

fn round_up8(x: usize) -> usize {
    x.div_ceil(8) * 8
}

/// Distributed **bitonic sort** whose pairwise block exchanges ride on CXL shared
/// memory (the analogue of [`crate::net_bitonic::net_bitonic`], which uses TCP).
/// `p` hosts (a power of two) each own an equal, cacheline-aligned block; the
/// bitonic network runs log²(p) compare-exchange rounds, and in each round the
/// XOR partner's block is read straight out of shared memory, merged, and the
/// kept half written back. Every block stays ascending, so concatenating hosts
/// 0..p yields the globally sorted array.
///
/// Blocks are padded to `blkp = round_up8(n/p)` so no two hosts share an output
/// cacheline; the double barrier per round makes every read happen before any
/// write.
pub struct SharedBitonic {
    data: ShmU64Array,
    n: usize,
    nhosts: usize,
    myid: u16,
    seed: u64,
    blk: usize,
    blkp: usize,
}

unsafe impl Send for SharedBitonic {}
unsafe impl Sync for SharedBitonic {}

impl SharedBitonic {
    pub fn create<A: Allocator>(alloc: &A, n: usize, seed: u64) -> (Self, Cacheline) {
        let nhosts = get_machine_cnt() as usize;
        assert!(
            nhosts.is_power_of_two(),
            "bitonic needs a power-of-2 host count (got {nhosts})"
        );
        assert!(
            n % nhosts == 0,
            "bitonic needs the host count to divide --nodes"
        );

        let blk = n / nhosts;
        let blkp = round_up8(blk.max(1));
        let data = ShmU64Array::from_cl(alloc_u64_region(alloc, nhosts * blkp));
        data.fill_flush(nhosts * blkp, 0);

        let offsets = Cacheline {
            d: [
                data.offset(),
                n as u64,
                nhosts as u64,
                seed,
                blk as u64,
                blkp as u64,
                0,
                0,
            ],
        };

        (
            SharedBitonic {
                data,
                n,
                nhosts,
                myid: get_machine_id(),
                seed,
                blk,
                blkp,
            },
            offsets,
        )
    }

    pub fn attach(offsets: &Cacheline) -> Self {
        SharedBitonic {
            data: ShmU64Array::from_offset(offsets.d[0]),
            n: offsets.d[1] as usize,
            nhosts: offsets.d[2] as usize,
            myid: get_machine_id(),
            seed: offsets.d[3],
            blk: offsets.d[4] as usize,
            blkp: offsets.d[5] as usize,
        }
    }

    pub fn run(&self, threads: usize) {
        let me = (self.myid - 1) as usize;
        let p = self.nhosts;
        let blk = self.blk;

        // Sort this host's block and publish it.
        let mut local = par_sort(gen_keys_range(self.seed, me * blk, blk), threads);
        {
            let _store_timer = CxlMetricTimer::store();
            for (i, v) in local.iter().enumerate() {
                self.data.store_local(me * self.blkp + i, *v);
            }
            self.data.flush_slice(me * self.blkp, blk);
        }
        barrier_wait_all();

        let mut k = 2;
        while k <= p {
            let mut j = k >> 1;
            while j > 0 {
                let partner = me ^ j;
                let ascending = (me & k) == 0;
                let keep_min = if ascending {
                    me < partner
                } else {
                    me > partner
                };

                barrier_wait_all(); // every block reflects the previous round
                let other: Vec<u64> = {
                    let _load_timer = CxlMetricTimer::load();
                    self.data.invalidate_slice(partner * self.blkp, blk);
                    (0..blk)
                        .map(|i| self.data.load_local(partner * self.blkp + i))
                        .collect()
                };
                barrier_wait_all(); // all reads done before any write

                local = merge_keep(&local, &other, keep_min);
                {
                    let _store_timer = CxlMetricTimer::store();
                    for (i, v) in local.iter().enumerate() {
                        self.data.store_local(me * self.blkp + i, *v);
                    }
                    self.data.flush_slice(me * self.blkp, blk);
                }
                j >>= 1;
            }
            k <<= 1;
        }
        barrier_wait_all();
    }

    pub fn collect(&self) -> Vec<u64> {
        let _load_timer = CxlMetricTimer::load();
        self.data.invalidate_range(self.nhosts * self.blkp);
        let mut full: Vec<u64> = Vec::with_capacity(self.n);
        for h in 0..self.nhosts {
            for i in 0..self.blk {
                full.push(self.data.load_local(h * self.blkp + i));
            }
        }
        full
    }
}
