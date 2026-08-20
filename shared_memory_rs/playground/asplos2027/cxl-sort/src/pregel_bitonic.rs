use crate::primitives::{ShmU64Array, alloc_u64_region};
use crate::utils::{gen_keys_range, merge_keep, par_sort};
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

/// Distributed **bitonic sort** whose pairwise block exchanges are explicit
/// message passing over the CXL IPC ring (the Pregel-style analogue of
/// [`crate::bitonic::SharedBitonic`]). `p` hosts (a power of two) each own an
/// equal block; every compare-exchange round swaps the whole block with the XOR
/// partner via IPC, merges, and keeps the appropriate half. The sorted blocks
/// are published into a shared result region that host 1 concatenates.
pub struct PregelBitonic {
    result: ShmU64Array,
    n: usize,
    nhosts: usize,
    myid: u16,
    seed: u64,
    blk: usize,
    blkp: usize,
}

unsafe impl Send for PregelBitonic {}
unsafe impl Sync for PregelBitonic {}

impl PregelBitonic {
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
        let result = ShmU64Array::from_cl(alloc_u64_region(alloc, nhosts * blkp));
        result.fill_flush(nhosts * blkp, 0);

        let offsets = Cacheline {
            d: [
                result.offset(),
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
            PregelBitonic {
                result,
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
        PregelBitonic {
            result: ShmU64Array::from_offset(offsets.d[0]),
            n: offsets.d[1] as usize,
            nhosts: offsets.d[2] as usize,
            myid: get_machine_id(),
            seed: offsets.d[3],
            blk: offsets.d[4] as usize,
            blkp: offsets.d[5] as usize,
        }
    }

    #[inline]
    fn drain(cl: &Cacheline, other: &mut Vec<u64>) {
        let count = cl.d[0] as usize;
        for k in 0..count {
            other.push(cl.d[1 + k]);
        }
    }

    /// Send our whole block to `partner` and receive theirs, draining incoming
    /// cachelines while we push so the ring never dead-locks.
    fn exchange(&self, ipc: &mut CXLIpc, partner: usize, local: &[u64]) -> Vec<u64> {
        let mut wait_spins = SpinCounter::new();
        let target = (partner + 1) as PeerMachineID;
        let mut other: Vec<u64> = Vec::with_capacity(self.blk);
        let mut i = 0;
        while i < self.blk {
            let end = (i + BATCH).min(self.blk);
            let mut cl = Cacheline::empty();
            cl.d[0] = (end - i) as u64;
            for (slot, idx) in (i..end).enumerate() {
                cl.d[1 + slot] = local[idx];
            }
            while ipc.try_send_to(target, &cl).is_err() {
                if let Ok(Some((_, rc))) = ipc.try_pop_any() {
                    Self::drain(&rc, &mut other);
                } else {
                    wait_spins.wait();
                }
            }
            i = end;
        }
        while other.len() < self.blk {
            match ipc.try_pop_any() {
                Ok(Some((_, cl))) => Self::drain(&cl, &mut other),
                Ok(None) => wait_spins.wait(),
                Err(e) => panic!("pregel bitonic: ipc error {e}"),
            }
        }
        other
    }

    pub fn run(&self, ipc: &mut CXLIpc) {
        let me = (self.myid - 1) as usize;
        let p = self.nhosts;

        let mut local = par_sort(
            gen_keys_range(self.seed, me * self.blk, self.blk),
            threads_hint(),
        );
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

                let other = self.exchange(ipc, partner, &local);
                local = merge_keep(&local, &other, keep_min);
                barrier_wait_all(); // separate rounds cleanly on the ring
                j >>= 1;
            }
            k <<= 1;
        }

        {
            let _store_timer = CxlMetricTimer::store();
            for (i, v) in local.iter().enumerate() {
                self.result.store_local(me * self.blkp + i, *v);
            }
            self.result.flush_slice(me * self.blkp, self.blk);
        }
        barrier_wait_all();
    }

    pub fn collect(&self) -> Vec<u64> {
        let _load_timer = CxlMetricTimer::load();
        self.result.invalidate_range(self.nhosts * self.blkp);
        let mut full: Vec<u64> = Vec::with_capacity(self.n);
        for h in 0..self.nhosts {
            for i in 0..self.blk {
                full.push(self.result.load_local(h * self.blkp + i));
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
