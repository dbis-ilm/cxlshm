use crate::primitives::{ShmU64Array, alloc_cachelines};
use shm_cxl::allocator_api2::alloc::Allocator;
use shm_cxl::core::Cacheline;
use shm_cxl::core::host::{get_machine_cnt, get_machine_id};
use shm_cxl::com::mpi::barrier::barrier_wait_all;

const K: usize = 16;

pub struct CohTest {
    data: ShmU64Array,
    nhosts: usize,
    myid: u16,
}

unsafe impl Send for CohTest {}
unsafe impl Sync for CohTest {}

impl CohTest {
    pub fn create<A: Allocator>(alloc: &A) -> (Self, Cacheline) {
        let nhosts = get_machine_cnt() as usize;
        let data = ShmU64Array::from_cl(alloc_cachelines(alloc, nhosts * K));
        data.fill_flush(nhosts * K * 8, 0);
        let offsets = Cacheline {
            d: [data.offset(), nhosts as u64, 0, 0, 0, 0, 0, 0],
        };
        (
            CohTest {
                data,
                nhosts,
                myid: get_machine_id(),
            },
            offsets,
        )
    }

    pub fn attach(offsets: &Cacheline) -> Self {
        CohTest {
            data: ShmU64Array::from_offset(offsets.d[0]),
            nhosts: offsets.d[1] as usize,
            myid: get_machine_id(),
        }
    }

    pub fn run(&self, rounds: u64) -> u64 {
        let me = (self.myid - 1) as usize;
        let mine = me * K * 8;
        let mut mismatches = 0u64;
        let mut reported = 0u64;

        barrier_wait_all();

        for r in 1..=rounds {
            for i in 0..(K * 8) {
                self.data.store_local(mine + i, r);
            }
            self.data.flush_slice(mine, K * 8);

            barrier_wait_all();

            for h in 0..self.nhosts {
                if h == me {
                    continue;
                }
                let base = h * K * 8;
                self.data.invalidate_slice(base, K * 8);
                for i in 0..(K * 8) {
                    let got = self.data.load_local(base + i);
                    if got != r {
                        mismatches += 1;
                        if reported < 12 {
                            println!(
                                "[cohtest] host {} round {r}: peer {} slot {i} expected {r} got {got} (lag {})",
                                self.myid,
                                h + 1,
                                r as i64 - got as i64
                            );
                            reported += 1;
                        }
                    }
                }
            }

            barrier_wait_all();
        }

        mismatches
    }
}
